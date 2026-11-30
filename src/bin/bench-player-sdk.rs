//! Deterministic encoded Player SDK benchmark; diagnostics stay outside timing.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use nekoc::{
    engine::Program,
    player::{FrameInput, Player},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Instant};

#[derive(Parser)]
struct Args {
    input: PathBuf,
    #[arg(long, default_value_t = 120)]
    frames: usize,
    #[arg(long, default_value_t = 30)]
    warmup: usize,
    #[arg(long)]
    interpreter: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.frames > 0 && args.frames <= 100_000 && args.warmup <= 100_000 - args.frames,
        "invalid frame count"
    );
    let source = nekoc::project::load_project(&args.input)?.value;
    let project = if nekoc::kitten4::is_kitten4(&source) {
        nekoc::kitten4::to_neko(&source)?
    } else {
        source
    };
    let program = Program::compile(&project)?;
    let mut player = Player::start(program, |engine| {
        engine.use_virtual_clock();
        engine.set_random_seed(1);
        if args.interpreter {
            engine.disable_jit();
        }
        Ok(())
    })?;
    let input = FrameInput::default();
    let mut frame_ms = Vec::with_capacity(args.frames);
    let mut warmup_ms = Vec::with_capacity(args.warmup);
    let mut instructions = 0u64;
    let mut pen_lines = 0usize;
    let mut active_frames = 0usize;
    let mut encoded_bytes = 0usize;
    let mut digest = Sha256::new();
    for frame in 0..args.warmup + args.frames {
        let started = Instant::now();
        let bytes = player.frame(&input)?;
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        // Decode/count/hash only after the measured SDK request has returned.
        let header_bytes = bytes.get(..4).context("missing frame length")?;
        let header = u32::from_le_bytes(header_bytes.try_into()?) as usize;
        let body = bytes.get(4..).context("missing frame body")?;
        let mut metadata: Value =
            serde_json::from_slice(body.get(..header).context("short metadata")?)?;
        ensure!(
            metadata["budget_yield"] == false,
            "frame {} hit output/instruction budget",
            frame + 1
        );
        let tail = body.get(header..).context("short pen tail")?;
        ensure!(tail.len().is_multiple_of(9 * 4), "invalid packed pen tail");
        if frame >= args.warmup {
            frame_ms.push(elapsed_ms);
            let count = metadata["instructions"]
                .as_u64()
                .context("missing instruction count")?;
            instructions += count;
            pen_lines += tail.len() / (9 * 4);
            active_frames += usize::from(count > 0);
            encoded_bytes += bytes.len();
        } else {
            warmup_ms.push(elapsed_ms);
        }
        metadata
            .as_object_mut()
            .context("frame metadata is not an object")?
            .remove("execute_us");
        let canonical_metadata = serde_json::to_vec(&metadata)?;
        digest.update((canonical_metadata.len() as u64).to_le_bytes());
        digest.update(canonical_metadata);
        digest.update((tail.len() as u64).to_le_bytes());
        digest.update(tail);
    }
    let normalized_wire_sha256 = format!("{:x}", digest.finalize());
    let final_state = player
        .engine()
        .oracle_snapshot((args.warmup + args.frames) as u32);
    println!(
        "{}",
        json!({
            "schema":"nekoc-player-sdk-perf-v1", "input":args.input,
            "frames":args.frames,"warmup":args.warmup,"seed":1,"deterministic":true,
            "interpreter":args.interpreter,"frame_ms":frame_ms,"warmup_ms":warmup_ms,
            "instructions":instructions,"pen_lines":pen_lines,"active_frames":active_frames,
            "encoded_bytes":encoded_bytes,"normalized_wire_sha256":normalized_wire_sha256,
            "final_state":final_state,
            "scope":"Player::frame including input, VM, frame construction, encoding, and line recycling. Decoding and diagnostics excluded. Wire digest retains every field except execute_us and all drawing bytes."
        })
    );
    Ok(())
}
