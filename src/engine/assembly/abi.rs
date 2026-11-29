//! Private, fixed-layout boundary for the hand-written native interpreter.
//!
//! Nothing here exposes Rust enum, Vec, Option, or reference-count layouts.

pub(super) mod statement {
    pub const SLOW: u64 = 0;
    pub const SET_GLOBAL: u64 = 1;
    pub const CHANGE_GLOBAL: u64 = 2;
    pub const SET_LOCAL: u64 = 3;
    pub const CHANGE_LOCAL: u64 = 4;
    pub const JUMP: u64 = 5;
    pub const BRANCH: u64 = 6;
    pub const COUNT: usize = 7;
}

pub(super) mod expression {
    pub const CONSTANT: u64 = 0;
    pub const GLOBAL: u64 = 1;
    pub const LOCAL: u64 = 2;
    pub const ADD: u64 = 3;
    pub const SUB: u64 = 4;
    pub const MUL: u64 = 5;
    pub const DIV: u64 = 6;
    pub const EQ: u64 = 7;
    pub const NE: u64 = 8;
    pub const LT: u64 = 9;
    pub const LE: u64 = 10;
    pub const GT: u64 = 11;
    pub const GE: u64 = 12;
    pub const AND: u64 = 13;
    pub const OR: u64 = 14;
    pub const NEG: u64 = 15;
    pub const NOT: u64 = 16;
    pub const ABS: u64 = 17;
    pub const SQRT: u64 = 18;
    pub const TRUTH: u64 = 19;
}

pub(super) mod exit {
    pub const REGION_END: usize = 0;
    pub const FUEL: usize = 1;
    pub const CONTROL: usize = 2;
    pub const UNSUPPORTED: usize = 3;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Instruction {
    pub kind: u64,
    pub expression_start: usize,
    pub expression_end: usize,
    pub target: usize,
    pub factor: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(super) struct Expression {
    pub kind: u64,
    pub payload: u64,
}

#[repr(C)]
pub(super) struct Context {
    pub instructions: *const Instruction,
    pub expressions: *const Expression,
    pub globals: *mut f64,
    pub locals: *mut f64,
    pub stack: *mut f64,
    pub pc: usize,
    pub end: usize,
    pub fuel: usize,
    pub executed: usize,
    pub expression_ops: usize,
    pub counts: *mut u64,
    pub exit: usize,
}
