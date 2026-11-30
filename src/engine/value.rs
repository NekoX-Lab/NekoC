//! Non-numeric values live beside numeric slots, keeping arithmetic unboxed.
use anyhow::{Result, ensure};
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
mod text;
pub use text::Text;

// A VM resource bound, not a claimed limit of either official player. A tiny
// concatenation DAG can describe exabytes before anyone asks to flatten it.
pub(super) const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

pub type List = Rc<RefCell<Vec<Cell>>>;
pub type Object = Rc<RefCell<Vec<(String, Cell)>>>;
// repr(u8): native code tests the tag byte of `Option<Cell>`; see jit::none_tag.
#[derive(Clone, Debug)]
#[repr(u8)]
pub enum Cell {
    Number(f64),
    Bool(bool),
    Text(Text),
    List(List),
    Null,
    /// Official K4 costume dropdown value: a fresh {style_id: string} object.
    Costume(Rc<str>),
    /// KN object properties preserve insertion order and reference identity.
    Object(Object),
    /// Missing JS object property; distinct from JSON null and numeric NaN.
    Undefined,
    /// K4 midi_get returns a fresh {id: value}, not a numeric piano key.
    Midi(Rc<Cell>),
}

type CloneKey = (bool, usize);
type CloneEntry = (CloneKey, Cell);

// One memo belongs to one complete graph copy. Small graphs need no tree nodes.
enum CloneSeen {
    Inline {
        entries: [Option<CloneEntry>; 4],
        len: usize,
    },
    Tree(BTreeMap<CloneKey, Cell>),
}

impl Default for CloneSeen {
    fn default() -> Self {
        Self::Inline {
            entries: std::array::from_fn(|_| None),
            len: 0,
        }
    }
}

impl CloneSeen {
    fn get(&self, key: &CloneKey) -> Option<&Cell> {
        match self {
            Self::Inline { entries, len } => {
                for (entry_key, value) in entries[..*len].iter().flatten() {
                    if entry_key == key {
                        return Some(value);
                    }
                }
                None
            }
            Self::Tree(seen) => seen.get(key),
        }
    }

    // The caller returns on a get() hit, so every inserted key is new.
    fn insert_unseen(&mut self, key: CloneKey, value: Cell) {
        match self {
            Self::Inline { entries, len } if *len < entries.len() => {
                entries[*len] = Some((key, value));
                *len += 1;
            }
            Self::Tree(seen) => {
                seen.insert(key, value);
            }
            Self::Inline { .. } => self.spill_and_insert(key, value),
        }
    }

    // Keep the moved array out of the recursive graph walk's stack frame.
    #[cold]
    #[inline(never)]
    fn spill_and_insert(&mut self, key: CloneKey, value: Cell) {
        let previous = std::mem::replace(self, Self::Tree(BTreeMap::new()));
        let Self::Inline { entries, .. } = previous else {
            unreachable!("only a full inline memo spills");
        };
        let Self::Tree(seen) = self else {
            unreachable!("memo was replaced with a tree");
        };
        for (entry_key, entry_value) in entries.into_iter().flatten() {
            seen.insert(entry_key, entry_value);
        }
        seen.insert(key, value);
    }
}

impl Cell {
    /// Strict equality search, with the needle tag dispatched once rather than
    /// once per item. Lists/costumes retain reference identity, NaN never matches.
    #[inline]
    pub fn index_in(&self, items: &[Cell]) -> Option<usize> {
        match self {
            Self::Number(needle) => {
                // Batch the negative-search common case without changing the
                // first-match result or coercing mixed-type list elements.
                let equal = |v: &Cell| matches!(v, Self::Number(n) if n == needle);
                let (chunks, rest) = items.as_chunks::<4>();
                for (i, chunk) in chunks.iter().enumerate() {
                    let hits = [
                        equal(&chunk[0]),
                        equal(&chunk[1]),
                        equal(&chunk[2]),
                        equal(&chunk[3]),
                    ];
                    if hits.iter().any(|&v| v) {
                        return Some(i * 4 + hits.iter().position(|&v| v).unwrap());
                    }
                }
                rest.iter()
                    .position(equal)
                    .map(|i| items.len() - rest.len() + i)
            }
            _ => items.iter().position(|v| v.equals(self)),
        }
    }
    /// Text operands are immutable and can be joined without copying prefixes.
    /// Freeze all other values now, especially lists which reporters may mutate
    /// later. Only the immutable bytes, never their conversion, are deferred.
    pub fn concat(a: &Self, b: &Self) -> Self {
        #[cfg(feature = "interp-profile")]
        let _profile = super::interp_profile::span("concat", &());
        let a = match a {
            Self::Text(text) => text.clone(),
            _ => a.text().into(),
        };
        let b = match b {
            Self::Text(text) => text.clone(),
            _ => b.text().into(),
        };
        Self::Text(Text::concat(&a, &b))
    }
    pub(super) fn try_concat(a: &Self, b: &Self) -> Result<Self> {
        let text = |value: &Self| -> Result<Text> {
            if let Self::Text(text) = value {
                check_text_growth(0, text.len())?;
                Ok(text.clone())
            } else {
                let mut out = String::new();
                value.append_bounded_text(&mut out)?;
                Ok(out.into())
            }
        };
        let (a, b) = (text(a)?, text(b)?);
        check_text_growth(a.len(), b.len())?;
        Ok(Self::Text(Text::concat(&a, &b)))
    }
    /// Coerce lists directly into a bounded result, checking each leaf and
    /// separator before allocating its bytes. Match text_guarded's cyclic-list
    /// and null/undefined-element behavior without an intermediate Vec<String>.
    pub(super) fn append_bounded_text(&self, out: &mut String) -> Result<()> {
        self.append_bounded_text_at(out, &mut Vec::new())
    }
    fn append_bounded_text_at(&self, out: &mut String, active: &mut Vec<usize>) -> Result<()> {
        fn append(out: &mut String, text: &str) -> Result<()> {
            check_text_growth(out.len(), text.len())?;
            out.push_str(text);
            Ok(())
        }
        match self {
            Self::Text(text) => {
                check_text_growth(out.len(), text.len())?;
                text.append_to(out);
                Ok(())
            }
            Self::List(items) => {
                let pointer = Rc::as_ptr(items) as usize;
                if active.contains(&pointer) || active.len() >= 128 {
                    return Ok(());
                }
                active.push(pointer);
                let result = (|| {
                    for (i, value) in items.borrow().iter().enumerate() {
                        if i != 0 {
                            append(out, ",")?;
                        }
                        if !matches!(value, Self::Null | Self::Undefined) {
                            value.append_bounded_text_at(out, active)?;
                        }
                    }
                    Ok(())
                })();
                active.pop();
                result
            }
            // Scalar conversions are small, independent of user string length.
            _ => append(out, &self.text()),
        }
    }
    pub fn from_json(value: &Value) -> Result<Self> {
        Self::from_json_at(value, 0)
    }
    fn from_json_at(value: &Value, depth: usize) -> Result<Self> {
        // Cells have recursive coercion/clone/drop consumers, unlike the
        // stack-safe project JSON owner. Reject deep initial data before any
        // recursive Cell tree is constructed, on native and wasm alike.
        ensure!(depth <= 128, "VM value nesting exceeds safety limit (128)");
        Ok(match value {
            Value::Null => Self::Null,
            Value::Bool(v) => Self::Bool(*v),
            Value::Number(v) => Self::Number(v.as_f64().unwrap_or(f64::NAN)),
            Value::String(v) => Self::Text(v.as_str().into()),
            Value::Array(v) => Self::List(Rc::new(RefCell::new(
                v.iter()
                    .map(|v| Self::from_json_at(v, depth + 1))
                    .collect::<Result<_>>()?,
            ))),
            Value::Object(v) => Self::Object(Rc::new(RefCell::new(
                v.iter()
                    .map(|(k, v)| Ok((k.clone(), Self::from_json_at(v, depth + 1)?)))
                    .collect::<Result<_>>()?,
            ))),
        })
    }
    pub fn number(&self) -> f64 {
        match self {
            Self::Number(n) => *n,
            Self::Bool(v) => u8::from(*v) as f64,
            Self::Null => 0.0,
            Self::Text(s) => s.number(),
            Self::List(_)
            | Self::Costume(_)
            | Self::Object(_)
            | Self::Undefined
            | Self::Midi(_) => f64::NAN,
        }
    }
    pub fn text(&self) -> String {
        self.text_with_js_nonfinite(false)
    }
    /// Length of the existing text coercion in UTF-16 code units. Scalar
    /// spellings are ASCII; mutable lists still perform their current coercion.
    pub fn text_length(&self) -> usize {
        match self {
            Self::Text(text) => text.utf16_len(),
            Self::Number(n) => ryu_js::Buffer::new().format(*n).len(),
            Self::Bool(v) => {
                if *v {
                    4
                } else {
                    5
                }
            }
            Self::Null => 0,
            Self::Undefined => 9,
            Self::Costume(_) | Self::Object(_) | Self::Midi(_) => 15,
            Self::List(_) => self.text().encode_utf16().count(),
        }
    }
    /// Both official products use JS String(number), including exponent notation.
    pub fn text_with_js_nonfinite(&self, _js_nonfinite: bool) -> String {
        self.text_guarded(&mut Vec::new())
    }
    fn text_guarded(&self, active: &mut Vec<usize>) -> String {
        match self {
            Self::Number(n) => crate::js_number::text(*n),
            Self::Bool(v) => v.to_string(),
            Self::Text(s) => {
                let mut out = String::with_capacity(s.len());
                s.append_to(&mut out);
                out
            }
            Self::Null => String::new(),
            Self::Costume(_) | Self::Object(_) | Self::Midi(_) => "[object Object]".into(),
            Self::Undefined => "undefined".into(),
            Self::List(_) => {
                let mut out = String::new();
                self.append_guarded_text(&mut out, active);
                out
            }
        }
    }
    /// Only `text()`'s owned result is streamed. Public append_text(List) keeps
    /// constructing its temporary first, so a borrow panic cannot expose a
    /// partially appended result in the caller's buffer.
    fn append_guarded_text(&self, out: &mut String, active: &mut Vec<usize>) {
        match self {
            Self::List(items) => {
                let pointer = Rc::as_ptr(items) as usize;
                if active.contains(&pointer) || active.len() >= 128 {
                    return;
                }
                active.push(pointer);
                {
                    let values = items.borrow();
                    // Every slot after the first contributes a separator even
                    // when its value is nullish, empty, cyclic, or too deep.
                    out.reserve(values.len().saturating_sub(1));
                    for (i, value) in values.iter().enumerate() {
                        if i != 0 {
                            out.push(',');
                        }
                        if !matches!(value, Self::Null | Self::Undefined) {
                            value.append_guarded_text(out, active);
                        }
                    }
                }
                active.pop();
            }
            _ => self.append_text(out),
        }
    }
    /// Appends `text()` without an intermediate allocation for scalar values.
    pub fn append_text(&self, out: &mut String) {
        self.append_text_with_js_nonfinite(out, false);
    }
    pub fn append_text_with_js_nonfinite(&self, out: &mut String, js_nonfinite: bool) {
        match self {
            Self::Number(n) => out.push_str(ryu_js::Buffer::new().format(*n)),
            Self::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
            Self::Text(s) => s.append_to(out),
            Self::Null => {}
            Self::Costume(_) | Self::Object(_) | Self::Midi(_) => out.push_str("[object Object]"),
            Self::Undefined => out.push_str("undefined"),
            Self::List(_) => out.push_str(&self.text_with_js_nonfinite(js_nonfinite)),
        }
    }
    pub fn truth(&self) -> bool {
        match self {
            Self::Number(n) => super::truth(*n),
            Self::Bool(b) => *b,
            Self::Text(s) => !s.is_empty(),
            Self::List(_) | Self::Costume(_) | Self::Object(_) | Self::Midi(_) => true,
            Self::Null | Self::Undefined => false,
        }
    }
    pub fn deep_clone(&self) -> Self {
        // Leaf clones only copy scalar bits or immutable Rc handles.
        match self {
            Self::List(_) | Self::Object(_) | Self::Midi(_) => self.deep_clone_graph(),
            _ => self.clone(),
        }
    }
    // Keep the inline memo's storage out of scalar-only callers' stack frames.
    #[inline(never)]
    fn deep_clone_graph(&self) -> Self {
        fn copy(value: &Cell, seen: &mut CloneSeen) -> Cell {
            let key = match value {
                Cell::List(v) => (false, Rc::as_ptr(v) as usize),
                Cell::Object(v) => (true, Rc::as_ptr(v) as usize),
                Cell::Midi(id) => return Cell::Midi(Rc::new(copy(id, seen))),
                _ => return value.clone(),
            };
            if let Some(value) = seen.get(&key) {
                return value.clone();
            }
            match value {
                Cell::List(v) => {
                    let out = Rc::new(RefCell::new(Vec::new()));
                    let cell = Cell::List(out.clone());
                    seen.insert_unseen(key, cell.clone());
                    *out.borrow_mut() = v.borrow().iter().map(|v| copy(v, seen)).collect();
                    cell
                }
                Cell::Object(v) => {
                    let out = Rc::new(RefCell::new(Vec::new()));
                    let cell = Cell::Object(out.clone());
                    seen.insert_unseen(key, cell.clone());
                    *out.borrow_mut() = v
                        .borrow()
                        .iter()
                        .map(|(k, v)| (k.clone(), copy(v, seen)))
                        .collect();
                    cell
                }
                _ => unreachable!(),
            }
        }
        let mut seen = CloneSeen::default();
        let cloned = copy(self, &mut seen);
        // KN copy_items must observe only graph-owned root references.
        drop(seen);
        cloned
    }
    pub fn equals(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Null, Self::Null) => true,
            (Self::Undefined, Self::Undefined) => true,
            (Self::List(a), Self::List(b)) => Rc::ptr_eq(a, b),
            (Self::Costume(a), Self::Costume(b)) => Rc::ptr_eq(a, b),
            (Self::Object(a), Self::Object(b)) => Rc::ptr_eq(a, b),
            (Self::Midi(a), Self::Midi(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
    /// K4 oiyH/logic_compare calls lodash isEqual (Y+p1), not JS ===.
    /// List search still uses `equals`/`index_in` and reference identity.
    #[inline]
    pub fn k4_equals(&self, other: &Self) -> bool {
        #[cfg(feature = "interp-profile")]
        let _profile = super::interp_profile::span("k4_equals", &());
        // Scalar equality never needs a traversal stack or cloned operands.
        // Keep the structural walker out of callers' scalar hot paths.
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
            (Self::Costume(a), Self::Costume(b)) => a == b,
            (Self::List(_), Self::List(_))
            | (Self::Object(_), Self::Object(_))
            | (Self::Midi(_), Self::Midi(_)) => self.k4_equals_structural(other),
            _ => self.equals(other),
        }
    }
    #[inline(never)]
    fn k4_equals_structural(&self, other: &Self) -> bool {
        // Explicit work stack avoids recursive comparison overflow. Track only
        // the active path, as lodash does, so shared lists need not alias alike.
        let mut work = vec![Some((self.clone(), other.clone()))];
        let mut active = Vec::new();
        while let Some(pair) = work.pop() {
            let Some((a, b)) = pair else {
                active.pop();
                continue;
            };
            let equal = match (&a, &b) {
                (Self::Number(a), Self::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
                (Self::List(a), Self::List(b)) => {
                    if Rc::ptr_eq(a, b) {
                        continue;
                    }
                    let pointers = (Rc::as_ptr(a) as usize, Rc::as_ptr(b) as usize);
                    if let Some(previous) = active
                        .iter()
                        .find(|&&(a, b)| a == pointers.0 || b == pointers.1)
                    {
                        if *previous != pointers {
                            return false;
                        }
                        continue;
                    }
                    let (a, b) = (a.borrow(), b.borrow());
                    if a.len() != b.len() {
                        return false;
                    }
                    active.push(pointers);
                    work.push(None);
                    work.extend(
                        a.iter()
                            .zip(b.iter())
                            .map(|(a, b)| Some((a.clone(), b.clone()))),
                    );
                    true
                }
                (Self::Costume(a), Self::Costume(b)) => a == b,
                (Self::Object(a), Self::Object(b)) => {
                    if Rc::ptr_eq(a, b) {
                        continue;
                    }
                    let pointers = (Rc::as_ptr(a) as usize, Rc::as_ptr(b) as usize);
                    if let Some(previous) = active
                        .iter()
                        .find(|&&(a, b)| a == pointers.0 || b == pointers.1)
                    {
                        if *previous != pointers {
                            return false;
                        }
                        continue;
                    }
                    let (a, b) = (a.borrow(), b.borrow());
                    if a.len() != b.len() {
                        return false;
                    }
                    active.push(pointers);
                    work.push(None);
                    for (key, value) in a.iter() {
                        let Some((_, other)) = b.iter().find(|(k, _)| k == key) else {
                            return false;
                        };
                        work.push(Some((value.clone(), other.clone())));
                    }
                    true
                }
                (Self::Midi(a), Self::Midi(b)) => {
                    work.push(Some(((**a).clone(), (**b).clone())));
                    true
                }
                _ => a.equals(&b),
            };
            if !equal {
                return false;
            }
        }
        true
    }
}

pub(super) fn check_text_growth(a: usize, b: usize) -> Result<()> {
    ensure!(
        a.checked_add(b).is_some_and(|n| n <= MAX_TEXT_BYTES),
        "text size exceeds VM safety limit ({MAX_TEXT_BYTES} bytes)"
    );
    Ok(())
}

#[cfg(test)]
mod equality_tests {
    use super::*;

    #[test]
    fn scalar_fast_path_matches_structural_walker_for_every_cell_pair() {
        let values = [
            Cell::Number(0.0),
            Cell::Number(-0.0),
            Cell::Number(17.0),
            Cell::Number(f64::NAN),
            Cell::Number(f64::INFINITY),
            Cell::Number(f64::NEG_INFINITY),
            Cell::Bool(false),
            Cell::Bool(true),
            Cell::Text("17".into()),
            Cell::Text(Text::concat(&"a".into(), &"中".into())),
            Cell::Text("a中".into()),
            Cell::Text("a文".into()),
            Cell::Null,
            Cell::Undefined,
            Cell::Costume("same-id".into()),
            Cell::Costume("same-id".into()),
            Cell::Costume("other-id".into()),
            Cell::List(Rc::new(RefCell::new(vec![Cell::Number(f64::NAN)]))),
            Cell::Object(Rc::new(RefCell::new(vec![("x".into(), Cell::Bool(true))]))),
            Cell::Midi(Rc::new(Cell::Number(1.0))),
        ];
        for a in &values {
            for b in &values {
                assert_eq!(a.k4_equals(b), a.k4_equals_structural(b), "{a:?}/{b:?}");
            }
        }
    }

    #[test]
    fn k4_structural_equality_does_not_change_strict_search() {
        let a = Cell::from_json(&serde_json::json!([[1, 2], true, "x"])).unwrap();
        let b = Cell::from_json(&serde_json::json!([[1, 2], true, "x"])).unwrap();
        assert!(a.k4_equals(&b));
        assert!(!a.equals(&b));
        assert_eq!(a.index_in(std::slice::from_ref(&b)), None);
        assert_eq!(a.index_in(std::slice::from_ref(&a)), Some(0));
        assert!(!a.k4_equals(&Cell::from_json(&serde_json::json!([[1, 3], true, "x"])).unwrap()));
        assert!(Cell::Number(f64::NAN).k4_equals(&Cell::Number(f64::NAN)));
        assert!(!Cell::Number(1.0).k4_equals(&Cell::Text("1".into())));
        assert!(Cell::Costume("id".into()).k4_equals(&Cell::Costume("id".into())));
    }

    #[test]
    fn k4_cyclic_lists_compare_without_recursion() {
        let a = Rc::new(RefCell::new(vec![]));
        let b = Rc::new(RefCell::new(vec![]));
        a.borrow_mut().push(Cell::List(a.clone()));
        b.borrow_mut().push(Cell::List(b.clone()));
        assert!(Cell::List(a.clone()).k4_equals(&Cell::List(b.clone())));
        b.borrow_mut().push(Cell::Null);
        assert!(!Cell::List(a.clone()).k4_equals(&Cell::List(b.clone())));
        a.borrow_mut().clear();
        b.borrow_mut().clear();
    }
}
impl Serialize for Cell {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        thread_local! {
            static ACTIVE: RefCell<Vec<(bool, usize)>> = const { RefCell::new(Vec::new()) };
        }
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                ACTIVE.with(|a| {
                    a.borrow_mut().pop();
                });
            }
        }
        let key = match self {
            Self::List(v) => Some((false, Rc::as_ptr(v) as usize)),
            Self::Object(v) => Some((true, Rc::as_ptr(v) as usize)),
            _ => None,
        };
        let _guard = if let Some(key) = key {
            let entered = ACTIVE.with(|a| {
                let mut a = a.borrow_mut();
                if a.contains(&key) || a.len() >= 128 {
                    false
                } else {
                    a.push(key);
                    true
                }
            });
            if !entered {
                return Err(serde::ser::Error::custom(
                    "cyclic or excessively deep Cell value",
                ));
            }
            Some(Guard)
        } else {
            None
        };
        match self {
            Self::Number(v) => v.serialize(s),
            Self::Bool(v) => v.serialize(s),
            Self::Text(v) => v.as_ref().serialize(s),
            Self::List(v) => v.borrow().serialize(s),
            Self::Null => s.serialize_none(),
            Self::Undefined => s.serialize_none(),
            Self::Object(v) => {
                use serde::ser::SerializeMap;
                let v = v.borrow();
                let mut map = s.serialize_map(Some(v.len()))?;
                for (key, value) in v.iter() {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
            Self::Costume(id) => {
                use serde::ser::SerializeMap;
                let mut map = s.serialize_map(Some(1))?;
                map.serialize_entry("style_id", id.as_ref())?;
                map.end()
            }
            Self::Midi(id) => {
                use serde::ser::SerializeMap;
                let mut map = s.serialize_map(Some(1))?;
                map.serialize_entry("id", id.as_ref())?;
                map.end()
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ListRef {
    Global(u32),
    Local(u32),
    Variable(u32),
    Expression(u32),
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    Global(usize),
    Local(usize),
}
/// Range into `Program::value_args`; keeps `ValueExpr` `Copy` so evaluation never
/// clones or drops heap data just to dispatch on an expression node.
#[derive(Clone, Copy, Debug)]
pub(super) struct Span {
    pub start: u32,
    pub len: u32,
}
/// Every interpreted reporter dispatches on this enum, so its size is a hot-path
/// cost (the whole `Program::values` table is scanned through the cache).
/// Payloads over 24 bytes live in side tables on `Program`; the variant keeps
/// a u32 index. `value_expr_stays_small` guards the limit.
#[derive(Clone, Copy, Debug)]
pub(super) enum ValueExpr {
    K4Frames,
    K4DomainError(usize),
    K4LegacyChoice,
    /// Index into `Program::k4_media`.
    K4Media(u32),
    KnPanel(super::kn_panel::Reporter),
    /// Evaluate the query, then return the official absent-OCR-cache result.
    OfflineOcrCheck(usize),
    /// Five evaluated sockets (in `Program::value_args`), then official
    /// disconnected-microbit NaN.
    OfflineMicrobitMap(Span),
    /// Official no-device LED query, after evaluating x and y once each.
    OfflineMicrobitLed([usize; 2]),
    Kitten4Add(usize, usize),
    Kitten4Arithmetic(usize, usize, super::Binary),
    Ranking(bool),
    Calculate(usize),
    Whole(usize),
    Number(super::Expr),
    /// Index into `Program::constants`.
    Constant(usize),
    Global(usize),
    Local(usize),
    List(ListRef),
    Parameter(usize),
    Payload,
    Received(usize),
    Contains(usize, usize),
    /// K4 String.indexOf/lastIndexOf, with 1-based UTF-16 positions.
    TextIndex(usize, usize, bool),
    Find(ListRef, usize, bool),
    Item(ListRef, Option<super::Expr>),
    CloudItem(ListRef, Option<usize>),
    Join(Span),
    Temporary(Span),
    Split(usize, usize),
    Select(usize, super::Expr, super::Expr),
    Convert(usize, bool),
    /// K4 additionally supports Boolean conversion and list-to-number coercion.
    Kitten4Convert(usize, u8),
    Compare(usize, usize, super::Binary),
    Logic(usize, usize, bool),
    /// logic_ternary: like the official runtime, both branches are evaluated.
    Ternary(usize, usize, usize),
    Not(usize),
    Boolean(usize),
    Encode64(usize),
    Decode64(usize),
    /// Official KN String code API, after nullish-to-empty String coercion.
    KnTextCase(usize, bool),
    ParseFloat(usize),
    ParseInt(usize, usize),
    IsNumber(usize, bool),
    /// Local weekday name (get_time week).
    WeekText,
    SceneId,
    K4Screen(usize, bool),
    CostumeName(usize),
    CostumeLiteral(usize),
    /// Reporter procedure call: (procedure entry index, call argument list).
    CallReturn(usize, usize),
    /// (original actor, clone index including 0 for original, native attribute)
    CloneProperty(usize, super::Expr, u8),
    /// Index into `Program::kn_clone_properties`.
    KnCloneProperty(u32),
    /// Index into `Program::k4_properties`.
    K4Property(u32),
    Answer,
    /// Last chosen option: index (true) or content.
    Choice(bool),
    /// Attribute (see `bump_attribute`) of the actor this collision script met.
    BumpProperty(u8),
    /// Entity target (MAX = self), private slot, optional clone ordinal.
    ActorVariable(usize, usize, Option<super::Expr>),
    ObjectLiteral(Span),
    ObjectGet(usize, usize),
    ObjectSet(usize, usize, usize),
    ObjectKeys(usize),
    JsonParse(usize),
    JsonStringify(usize),
}

#[cfg(test)]
#[path = "value/coercion_tests.rs"]
mod coercion_tests;

#[cfg(test)]
#[path = "value/deep_clone_tests.rs"]
mod deep_clone_tests;

#[cfg(test)]
mod performance_regressions {
    use super::*;

    #[test]
    fn value_expr_stays_small() {
        // Keep the dispatch table compact; this is a layout guard, not a
        // measured speedup. Move large payloads to a Program side table.
        assert!(std::mem::size_of::<ValueExpr>() <= 32);
    }

    #[test]
    fn specialized_search_keeps_strict_types_nan_zero_and_identity() {
        let list = Cell::from_json(&serde_json::json!([1, 2])).unwrap();
        let costume = Cell::Costume("a".into());
        let items = vec![
            Cell::Text("1".into()),
            Cell::Bool(true),
            Cell::Number(f64::NAN),
            Cell::Number(-0.0),
            Cell::Number(1.0),
            list.clone(),
            costume.clone(),
            Cell::Null,
        ];
        for needle in items.iter().chain(
            [
                Cell::Number(0.0),
                Cell::Number(9.0),
                Cell::from_json(&serde_json::json!([1, 2])).unwrap(),
                Cell::Costume("a".into()),
            ]
            .iter(),
        ) {
            assert_eq!(
                needle.index_in(&items),
                items.iter().position(|v| v.equals(needle))
            );
        }
        for length in 0..33 {
            for at in 0..=length {
                let mut items = vec![Cell::Number(0.0); length];
                if at < length {
                    items[at] = Cell::Number(1.0);
                }
                assert_eq!(
                    Cell::Number(1.0).index_in(&items),
                    (at < length).then_some(at)
                );
            }
        }
    }

    #[test]
    fn concatenation_matches_scalar_and_nested_list_stringification() {
        let values = [
            Cell::Text("猫abc".repeat(4096).into()),
            Cell::Text("".into()),
            Cell::Number(f64::NAN),
            Cell::Number(f64::INFINITY),
            Cell::Number(-0.0),
            Cell::Number(1e21),
            Cell::Bool(false),
            Cell::Null,
            Cell::Undefined,
            Cell::Costume("x".into()),
            Cell::from_json(&serde_json::json!([1, ["猫", null], true])).unwrap(),
        ];
        for a in &values {
            for b in &values {
                assert_eq!(
                    Cell::concat(a, b).text(),
                    format!("{}{}", a.text(), b.text())
                );
            }
        }
    }

    #[test]
    fn deferred_text_is_observed_consistently_by_all_scalar_consumers() {
        let text = Cell::concat(&Cell::Text("12".into()), &Cell::Text(".5".into()));
        assert_eq!(text.number(), 12.5);
        assert!(text.truth());
        let flat = Cell::Text("12.5".into());
        assert!(text.equals(&flat));
        assert!(text.k4_equals(&flat));
        assert_eq!(text.index_in(&[flat]), Some(0));
        assert_eq!(serde_json::to_string(&text).unwrap(), "\"12.5\"");
        let mut out = "prefix:".to_owned();
        text.append_text(&mut out);
        assert_eq!(out, "prefix:12.5");
    }
}
