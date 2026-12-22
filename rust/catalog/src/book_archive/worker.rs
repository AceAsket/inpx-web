//! Private helper of the standalone server. Pass the already validated file
//! descriptor as stdin. No library path or destination is opened on request.
use super::*;
use std::os::fd::AsFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};

static ENABLED: AtomicBool = AtomicBool::new(false);
pub const DECODER_WORKER: &str = "--inpx-7z-worker";
pub fn enable_decoder_worker() {
    ENABLED.store(true, Ordering::Relaxed);
}

pub fn decoder_worker(member: &str, limit: u64) -> i32 {
    // Best effort only. The actual limit is enforced by the decoder.
    let _ = fs::write("/proc/self/oom_score_adj", "1000");
    LOW_MEMORY_MODE.store(true, Ordering::Relaxed);
    let work = || -> Extraction<()> {
        let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        let input = crate::book_source::Input {
            file,
            path: "stdin.7z".into(),
            member: Some(member.to_owned()),
        };
        let mut writer = BufWriter::with_capacity(READER_BYTES, io::stdout().lock());
        extract_if(input, &mut writer, limit, |_| true)?;
        writer.flush()?;
        Ok(())
    };
    match work() {
        Ok(()) if take_large_use() => 10,
        Ok(()) => 0,
        Err(Failure::DecoderMemory { .. }) => 42,
        Err(Failure::Limit) => 43,
        Err(Failure::Missing) => 44,
        Err(Failure::InvalidType) => 45,
        Err(Failure::Unsupported) => 46,
        Err(Failure::Other(_)) => 47,
    }
}

pub(super) fn enabled(input: &crate::book_source::Input) -> bool {
    ENABLED.load(Ordering::Relaxed)
        && is_low_memory_mode()
        && input.member.is_some()
        && input
            .path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("7z"))
}

pub(super) fn extract(
    input: crate::book_source::Input,
    output: &mut impl Write,
    limit: u64,
) -> Extraction<()> {
    let _permit = LARGE_DECODER.lock().unwrap_or_else(|e| e.into_inner());
    let mut child = Command::new(std::env::current_exe()?)
        .arg(DECODER_WORKER)
        .arg(input.member.ok_or(Failure::Missing)?)
        .arg(limit.to_string())
        .stdin(Stdio::from(input.file))
        .stdout(Stdio::piped())
        .spawn()?;
    let result = io::copy(
        &mut child.stdout.take().unwrap().take(limit.saturating_add(1)),
        output,
    );
    if result.as_ref().is_err() || result.as_ref().is_ok_and(|n| *n > limit) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if result? > limit {
        return Err(Failure::Limit);
    }
    if status.signal() == Some(libc::SIGKILL) {
        return Err(Failure::DecoderMemory {
            needed: LARGE_DECODER_KIB,
            limit: budget::available_kib(),
        });
    }
    match status.code() {
        Some(0) => Ok(()),
        Some(10) => {
            LARGE_USED.set(true);
            Ok(())
        }
        Some(42) => Err(Failure::DecoderMemory {
            needed: LARGE_DECODER_KIB,
            limit: budget::available_kib(),
        }),
        Some(43) => Err(Failure::Limit),
        Some(44) => Err(Failure::Missing),
        Some(45) => Err(Failure::InvalidType),
        Some(46) => Err(Failure::Unsupported),
        _ => Err(io::Error::other("7z extraction failed").into()),
    }
}
