//! Physical process operations. The caller owns Task authorization, reliable results and observers.
use super::*;
use base64::Engine;
use pl_tool_command::process::MAX_MODEL_BODY_BYTES;

impl<B: CommandBackend> CommandProcessManager<B> {
    pub(crate) fn authorize_bound_process(
        &self,
        pid: &str,
        domain: &str,
    ) -> Result<(), ProcessError> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let authorization = match state.entries.get(pid) {
            Some(entry) => entry.target.authorization(),
            None => state
                .occupied
                .get(pid)
                .and_then(|reservation| reservation.authorization.as_ref()),
        };
        if authorization.is_some_and(|authorization| !authorization.is_active()) {
            return Err(ProcessError::new(
                ProcessErrorCode::PermissionDenied,
                format!("execution domain {domain:?} permission was revoked"),
            ));
        }
        Ok(())
    }

    pub(crate) fn missing_process() -> ProcessError {
        ProcessError::new(
            ProcessErrorCode::NotFound,
            "process is not resident in this Thread",
        )
    }

    async fn proc_entry(
        &self,
        pid: &str,
        domain: Option<&str>,
    ) -> Result<Arc<CommandProcessEntry<B>>, ProcessError> {
        self.find_proc_entry(pid, domain)
            .await?
            .ok_or_else(Self::missing_process)
    }

    async fn find_proc_entry(
        &self,
        pid: &str,
        domain: Option<&str>,
    ) -> Result<Option<Arc<CommandProcessEntry<B>>>, ProcessError> {
        let Some(entry) = self.entry(pid).await else {
            return Ok(None);
        };
        if domain.is_some_and(|domain| domain != entry.execution.domain) {
            return Err(ProcessError::new(
                ProcessErrorCode::DomainMismatch,
                "pid is bound to another domain",
            ));
        }
        entry.target.check_authority().map_err(|error| {
            ProcessError::new(ProcessErrorCode::PermissionDenied, error.to_string())
        })?;
        Ok(Some(entry))
    }

    /// Immutable original connection metadata; never resolve the pid through a fresh catalog.
    pub async fn process_metadata(&self, pid: &str) -> Option<ToolExecutionMetadata> {
        self.entry(pid).await.map(|entry| entry.execution.clone())
    }

    /// Called only after the Owner has durably retained the terminal result and capture references.
    /// Further queries for this pid must then use the Owner's saved result.
    pub async fn forget_terminal(&self, pid: &str) -> bool {
        let Some(entry) = self.entry(pid).await else {
            return false;
        };
        if !entry.is_final().await {
            return false;
        }
        let removed = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .remove(pid);
        drop(removed);
        true
    }

    /// Current physical observation. It neither consumes output nor marks a Lua wait observed.
    pub async fn process_result(
        &self,
        pid: &str,
        domain: Option<&str>,
        max_output_bytes: usize,
    ) -> Result<ProcessResult, ProcessError> {
        let entry = self.proc_entry(pid, domain).await?;
        let (snapshot, _) = entry
            .snapshot(max_output_bytes.min(MAX_MODEL_BODY_BYTES))
            .await;
        Ok(ProcessResult::from_snapshot(
            pid,
            &entry.execution.domain,
            &snapshot,
        ))
    }
    /// An empty slot is distinct from any error of the original capture backend.
    pub(crate) async fn read_if_registered(
        &self,
        pid: &str,
        fd: u8,
        options: ProcessReadOptions,
    ) -> Result<Option<ProcessReadPage>, ProcessError> {
        let stream = match fd {
            1 => super::super::CommandCaptureStream::Stdout,
            2 => super::super::CommandCaptureStream::Stderr,
            _ => {
                return Err(ProcessError::new(
                    ProcessErrorCode::InvalidArgument,
                    "read requires fd 1 or 2",
                ));
            }
        };
        let limit = options.limit.unwrap_or(16_384);
        if !(1..=65_536).contains(&limit) {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "limit must be in 1..65536",
            ));
        }
        let cursor = options.cursor.unwrap_or(0);
        if cursor > 9_007_199_254_740_991 {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "cursor must be a nonnegative safe integer",
            ));
        }
        let Some(entry) = self.find_proc_entry(pid, options.domain.as_deref()).await? else {
            return Ok(None);
        };
        let mut page = entry
            .target
            .backend
            .read_capture(&entry.output_target, stream, cursor, limit + 3)
            .await?;
        let (terminal, capture_finished, confirmed, failed) = {
            let state = entry.state.lock().await;
            (
                state.is_final(),
                state.capture_completion_observed,
                state
                    .capture_result
                    .as_ref()
                    .and_then(|capture| capture.stream(stream).confirmed_bytes),
                state
                    .capture_result
                    .as_ref()
                    .map_or(state.output_failure.is_some(), |capture| {
                        capture.stream(stream).state
                            != crate::command::CommandCaptureState::Complete
                    }),
            )
        };
        // The file-size observation may precede final capture completion. Never claim
        // EOF on that earlier prefix when the final confirmed extent has grown.
        let extent_complete = confirmed.is_none_or(|confirmed| confirmed <= page.available_bytes);
        let available = confirmed
            .unwrap_or(page.available_bytes)
            .min(page.available_bytes);
        if cursor > available {
            return Err(ProcessError::new(
                ProcessErrorCode::StaleCursor,
                "cursor exceeds retained capture",
            ));
        }
        page.bytes
            .truncate(page.bytes.len().min((available - cursor) as usize));
        page.available_bytes = available;
        entry.target.check_authority().map_err(|error| {
            ProcessError::new(ProcessErrorCode::PermissionDenied, error.to_string())
        })?;
        capture_page(
            pid,
            fd,
            options,
            page,
            terminal && capture_finished && extent_complete,
            failed,
        )
        .map(Some)
    }
}

impl<B: CommandBackend> ProcessControl for CommandProcessManager<B> {
    async fn ps(
        &self,
        pid: Option<&str>,
        domain: Option<&str>,
    ) -> Result<Vec<ProcessInfo>, ProcessError> {
        if let Some(pid) = pid {
            return Ok(vec![self.process_result(pid, domain, 0).await?.info]);
        }
        let mut entries: Vec<_> = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .values()
            .cloned()
            .collect();
        entries.sort_by_key(|entry| entry.started_sequence);
        let mut results = Vec::new();
        for entry in entries {
            if domain.is_some_and(|domain| domain != entry.execution.domain) {
                continue;
            }
            // Revoked entries must not leak through broad listing.
            if entry.target.check_authority().is_err() {
                continue;
            }
            let (snapshot, _) = entry.snapshot(0).await;
            results.push(
                ProcessResult::from_snapshot(&entry.process_id, &entry.execution.domain, &snapshot)
                    .info,
            );
        }
        Ok(results)
    }

    async fn read(
        &self,
        pid: &str,
        fd: u8,
        options: ProcessReadOptions,
    ) -> Result<ProcessReadPage, ProcessError> {
        self.read_if_registered(pid, fd, options)
            .await?
            .ok_or_else(Self::missing_process)
    }

    async fn write(
        &self,
        pid: &str,
        fd: u8,
        data: &[u8],
        domain: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<ProcessWriteReceipt, ProcessError> {
        if fd != 0 {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "write requires fd 0",
            ));
        }
        if data.len() > MAX_MODEL_BODY_BYTES {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "stdin write exceeds 65536 bytes",
            ));
        }
        let entry = self.proc_entry(pid, domain).await?;
        let mut input = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ProcessError::new(ProcessErrorCode::Cancelled, "stdin write cancelled")),
            input = entry.stdin.lock() => input,
        };
        entry.target.check_available().map_err(|error| {
            ProcessError::new(ProcessErrorCode::DomainUnavailable, error.to_string())
        })?;
        if input.close_state != crate::command::StdinCloseState::Open
            || !entry.can_accept_input().await
        {
            return Err(ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "stdin is closed or process exited",
            ));
        }
        let writer = input.writer.as_mut().ok_or_else(|| {
            ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "process has no interactive stdin",
            )
        })?;
        // AsyncWriteExt::write is cancellation safe. Exactly one write: never resend accepted bytes.
        let written_bytes = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ProcessError::new(ProcessErrorCode::Cancelled, "stdin write cancelled")),
            _ = entry.input_stopped.cancelled() => return Err(ProcessError::new(ProcessErrorCode::NotAvailable, "process exited during stdin write")),
            result = writer.write(data) => result.map_err(|error| ProcessError::new(ProcessErrorCode::ExecutionFailed, error.to_string()))?,
        };
        Ok(ProcessWriteReceipt { written_bytes })
    }

    async fn close(
        &self,
        pid: &str,
        fd: u8,
        domain: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<ProcessCloseReceipt, ProcessError> {
        if fd != 0 {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "close requires fd 0",
            ));
        }
        let entry = self.proc_entry(pid, domain).await?;
        let mut input = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ProcessError::new(ProcessErrorCode::Cancelled, "stdin close cancelled")),
            input = entry.stdin.lock() => input,
        };
        if input.close_state == crate::command::StdinCloseState::Closed {
            if entry.interactive {
                return Ok(ProcessCloseReceipt { closed: true });
            }
            return Err(ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "process has no interactive stdin",
            ));
        }
        if !entry.can_accept_input().await {
            return Err(ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "process has exited",
            ));
        }
        entry.target.check_available().map_err(|error| {
            ProcessError::new(ProcessErrorCode::DomainUnavailable, error.to_string())
        })?;
        input.writer.take();
        input.close_state = crate::command::StdinCloseState::Closed;
        Ok(ProcessCloseReceipt { closed: true })
    }

    async fn kill(
        &self,
        pid: &str,
        domain: Option<&str>,
    ) -> Result<ProcessCancelReceipt, ProcessError> {
        let entry = self.proc_entry(pid, domain).await?;
        // A terminal observation wins over a late kill; do not rewrite a completed fact.
        let state = entry.state.lock().await;
        if !state.is_final() {
            entry.cancellation.cancel();
        }
        Ok(ProcessCancelReceipt {
            id: pid.into(),
            cancel_requested: entry.cancellation.is_cancelled(),
        })
    }

    async fn wait(
        &self,
        pid: &str,
        domain: Option<&str>,
        timeout: Option<Duration>,
        cancellation: CancellationToken,
    ) -> Result<ProcessWaitResult, ProcessError> {
        if timeout.is_some_and(|timeout| timeout.is_zero()) {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "wait timeout must be positive",
            ));
        }
        let entry = self.proc_entry(pid, domain).await?;
        let deadline = timeout
            .map(|timeout| {
                tokio::time::Instant::now()
                    .checked_add(timeout)
                    .ok_or_else(|| {
                        ProcessError::new(
                            ProcessErrorCode::InvalidArgument,
                            "wait timeout overflows platform clock",
                        )
                    })
            })
            .transpose()?;
        loop {
            let notified = entry.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (snapshot, _) = entry.snapshot(MAX_MODEL_BODY_BYTES).await;
            if snapshot.state.is_final() {
                return Ok(ProcessWaitResult::Terminal(Box::new(
                    ProcessResult::from_snapshot(pid, &entry.execution.domain, &snapshot),
                )));
            }
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(ProcessError::new(ProcessErrorCode::Cancelled, "process wait cancelled; process continues")),
                _ = notified => {},
                _ = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let (snapshot, _) = entry.snapshot(MAX_MODEL_BODY_BYTES).await;
                    if snapshot.state.is_final() { continue; }
                    return Ok(ProcessWaitResult::Timeout(ProcessWaitTimeout {
                        pid: pid.into(), domain: entry.execution.domain.clone(),
                        status: ProcessStatus::Running, timed_out: true,
                    }));
                },
            }
            entry.target.check_authority().map_err(|error| {
                ProcessError::new(ProcessErrorCode::PermissionDenied, error.to_string())
            })?;
        }
    }
}

/// The same byte-cursor/encoding rules apply to live capture and immutable retained resources.
pub(crate) fn capture_page(
    pid: &str,
    fd: u8,
    options: ProcessReadOptions,
    page: crate::command::CommandCapturePage,
    settled: bool,
    truncated: bool,
) -> Result<ProcessReadPage, ProcessError> {
    if !matches!(fd, 1 | 2) {
        return Err(ProcessError::new(
            ProcessErrorCode::InvalidArgument,
            "read requires fd 1 or 2",
        ));
    }
    let limit = options.limit.unwrap_or(16_384);
    if !(1..=65_536).contains(&limit) {
        return Err(ProcessError::new(
            ProcessErrorCode::InvalidArgument,
            "limit must be in 1..65536",
        ));
    }
    let cursor = options.cursor.unwrap_or(0);
    if cursor > 9_007_199_254_740_991 || cursor > page.available_bytes {
        return Err(ProcessError::new(
            ProcessErrorCode::StaleCursor,
            "cursor exceeds retained capture",
        ));
    }
    if page.bytes.len() as u64 > page.available_bytes - cursor {
        return Err(ProcessError::new(
            ProcessErrorCode::NotAvailable,
            "capture page exceeds its original byte extent",
        ));
    }
    let at_end = cursor + page.bytes.len() as u64 == page.available_bytes;
    let count = match options.encoding.unwrap_or_default() {
        ProcessEncoding::Base64 => page.bytes.len().min(limit),
        ProcessEncoding::Utf8 => utf8_page_length(&page.bytes, limit, settled && at_end),
    };
    let data = match options.encoding.unwrap_or_default() {
        ProcessEncoding::Base64 => {
            base64::engine::general_purpose::STANDARD.encode(&page.bytes[..count])
        }
        ProcessEncoding::Utf8 => String::from_utf8_lossy(&page.bytes[..count]).into_owned(),
    };
    let next_cursor = cursor + count as u64;
    Ok(ProcessReadPage {
        pid: pid.into(),
        fd,
        cursor,
        next_cursor,
        data,
        eof: settled && next_cursor >= page.available_bytes,
        truncated,
    })
}

/// Avoid cutting a complete UTF-8 scalar; retain incomplete tail bytes until the next read.
/// A limit smaller than the first scalar allows that one scalar (at most four raw bytes).
fn utf8_page_length(bytes: &[u8], limit: usize, eof: bool) -> usize {
    let mut cursor = 0;
    while cursor < bytes.len() && cursor < limit {
        match std::str::from_utf8(&bytes[cursor..]) {
            Ok(text) => {
                let mut end = cursor;
                for ch in text.chars() {
                    let next = end + ch.len_utf8();
                    if next > limit && end > 0 {
                        break;
                    }
                    end = next;
                    if end >= limit {
                        break;
                    }
                }
                return end;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                if cursor + valid >= limit {
                    let valid_text = std::str::from_utf8(&bytes[cursor..cursor + valid])
                        .expect("validated UTF-8 prefix");
                    let mut end = cursor;
                    for ch in valid_text.chars() {
                        let next = end + ch.len_utf8();
                        if next > limit && end > 0 {
                            break;
                        }
                        end = next;
                        if end >= limit {
                            break;
                        }
                    }
                    return end;
                }
                cursor += valid;
                match error.error_len() {
                    Some(length) => cursor = (cursor + length).min(limit),
                    None => return if eof { bytes.len().min(limit) } else { cursor },
                }
            }
        }
    }
    cursor
}
