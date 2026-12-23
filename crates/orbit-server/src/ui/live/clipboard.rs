//! Explicit text transfers only. Clipboard contents never go in arguments or logs.
use super::*;
use std::process::Stdio;
use tokio::process::Command;

pub(super) const LIMIT: usize = 32 * 1024;
const FAILED: &str = "Could not access the Mac clipboard.";
const SIZE: &str = "Clipboard text exceeds 32 KiB.";

fn validate(text: &str) -> Result<(), &'static str> {
    if text.len() > LIMIT {
        return Err(SIZE);
    }
    if text.is_empty() || text.contains('\0') {
        return Err("Use nonempty plain text.");
    }
    // pbcopy treats these headers as rich text or PostScript.
    if text.starts_with("{\\rtf") || text.starts_with("%!PS-Adobe") {
        return Err("Rich text and PostScript are unsupported.");
    }
    Ok(())
}

async fn transfer(mut cmd: Command, text: Option<&str>) -> Result<String, &'static str> {
    if let Some(text) = text {
        validate(text)?;
    }
    let mut child = cmd
        .env_clear()
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(if text.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(if text.is_none() { Stdio::piped() } else { Stdio::null() })
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let mut result = String::new();
    if let Some(text) = text {
        let mut stdin = child.stdin.take().ok_or(FAILED)?;
        stdin.write_all(text.as_bytes()).await.map_err(|_| FAILED)?;
    } else {
        let mut buf = Vec::new();
        child
            .stdout
            .take()
            .ok_or(FAILED)?
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut buf)
            .await
            .map_err(|_| FAILED)?;
        if buf.len() > LIMIT {
            return Err(SIZE);
        }
        result = String::from_utf8(buf).map_err(|_| "The Mac clipboard does not contain plain text.")?;
        validate(&result)?;
    }
    if !child.wait().await.map_err(|_| FAILED)?.success() {
        return Err(FAILED);
    }
    Ok(result)
}

pub(super) async fn handle(s: &AppState, owner: Uuid, id: Uuid, text: Option<&str>) -> Response {
    let (busy, commands) = {
        let slot = s.live.0.lock().await;
        let Some(lease) = slot
            .as_ref()
            .filter(|l| l.matches(owner, id) && l.frames.borrow().0 > 0)
        else {
            return StatusCode::GONE.into_response();
        };
        (lease.clipboard.clone(), lease.commands.clone())
    };
    let Ok(_guard) = busy.try_lock() else {
        return (StatusCode::CONFLICT, "Another clipboard transfer is in progress.").into_response();
    };
    let cmd = if text.is_some() {
        Command::new("/usr/bin/pbcopy")
    } else {
        let mut cmd = Command::new("/usr/bin/pbpaste");
        cmd.args(["-Prefer", "txt"]);
        cmd
    };
    let result = tokio::select! {
        biased;
        _ = commands.closed() => return StatusCode::GONE.into_response(),
        r = timeout(Duration::from_secs(2), transfer(cmd,text)) => r,
    };
    if !s.live.0.lock().await.as_ref().is_some_and(|l| l.matches(owner, id)) {
        return StatusCode::GONE.into_response();
    }
    match result {
        Ok(Ok(value)) => ([(header::CACHE_CONTROL, "no-store")], Json(json!({"text":value}))).into_response(),
        Ok(Err(msg)) => (StatusCode::UNPROCESSABLE_ENTITY, msg).into_response(),
        Err(_) => (StatusCode::GATEWAY_TIMEOUT, "Mac clipboard timed out.").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_plain_text() {
        assert!(validate(&"a".repeat(LIMIT)).is_ok());
        assert_eq!(validate(&"🌍".repeat(LIMIT / 4 + 1)), Err(SIZE));
        for text in ["", "a\0b", "{\\rtf1", "%!PS-Adobe-3.0"] {
            assert!(validate(text).is_err());
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn isolated_transfer() {
        let text = "Orbit\n🌍 & + %";
        let mut printer = Command::new("/usr/bin/printf");
        printer.args(["%s", text]);
        assert_eq!(transfer(printer, None).await.unwrap(), text);
        assert_eq!(transfer(Command::new("/bin/cat"), Some(text)).await.unwrap(), "");
        let mut large = Command::new("/usr/bin/printf");
        large.arg("%40000s");
        assert_eq!(transfer(large, None).await, Err(SIZE));
        assert!(transfer(Command::new("/no-such-orbit-tool"), Some(text)).await.is_err());
    }
}
