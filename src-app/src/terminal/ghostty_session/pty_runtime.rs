use super::*;

pub(super) fn publish_child_exit_once(inner: &SessionInner, code: i32, signal: Option<String>) {
    if inner
        .exit_published
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::ChildExited { code, signal });
    }
}

pub(super) fn release_queued_input_bytes(inner: &SessionInner, released: usize) {
    if released == 0 {
        return;
    }
    let _ = inner
        .queued_input_bytes
        .try_update(Ordering::AcqRel, Ordering::Acquire, |queued| {
            Some(queued.saturating_sub(released))
        });
}

pub(super) fn stop_session_input(inner: &SessionInner) {
    let discarded = inner.mailbox.stop_accepting_input();
    release_queued_input_bytes(inner, discarded);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_output_batch(
    inner: &SessionInner,
    mailbox: &RuntimeMailbox,
    terminal: &mut ghostty::DisplayTerminal,
    writer: &mut Option<Box<dyn Write + Send>>,
    marks_scanner: &mut Osc133Scanner,
    service_output_tail: &mut ServiceOutputTail,
    last_recent_output_refresh: &mut Option<Instant>,
    recent_output_pending: &mut bool,
    gate: &mut PublishGate,
    first: Vec<u8>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut processed_bytes = 0usize;
    let mut chunks = Vec::with_capacity(OUTPUT_BUFFER_COUNT);
    let mut next = Some(first);

    let result = (|| {
        while let Some(bytes) = next.take() {
            processed_bytes = processed_bytes.saturating_add(bytes.len());
            chunks.push(bytes);
            let Some(bytes) = chunks.last() else {
                return Err("Ghostty output batch lost its current chunk".into());
            };
            let emitted_mark = feed_recording_marks(inner, terminal, marks_scanner, bytes)?;
            service_output_tail.advance(bytes);
            if handle_engine_events(inner, terminal, writer)?.program_reset {
                forget_command_marks(inner);
                gate.note_program_reset();
            }
            #[cfg(test)]
            inner
                .processed_output_bytes
                .fetch_add(bytes.len(), Ordering::AcqRel);

            if emitted_mark
                || inner.shutdown_sent.load(Ordering::Acquire)
                || processed_bytes >= OUTPUT_BATCH_MAX_BYTES
                || started.elapsed() >= OUTPUT_BATCH_MAX_TIME
            {
                break;
            }
            next = mailbox.try_recv_consecutive_output();
        }

        *recent_output_pending = true;
        let service_output_ready = refresh_recent_output_lines(
            inner,
            service_output_tail,
            last_recent_output_refresh,
            recent_output_pending,
        );
        gate.request(inner, terminal)?;
        if service_output_ready {
            queue_service_output_ready(inner);
        }
        Ok(())
    })();

    for bytes in chunks {
        mailbox.recycle_output_buffer(bytes);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_input_discards_queued_bytes_and_rejects_new_input() {
        let mailbox = RuntimeMailbox::new();
        assert!(
            mailbox
                .try_send_control(RuntimeMessage::Input(b"first".to_vec()))
                .is_ok()
        );
        assert!(
            mailbox
                .try_send_control(RuntimeMessage::ClearSelection)
                .is_ok()
        );
        assert!(
            mailbox
                .try_send_control(RuntimeMessage::Input(b"second".to_vec()))
                .is_ok()
        );

        assert_eq!(mailbox.stop_accepting_input(), 11);
        assert!(matches!(
            mailbox.try_send_control(RuntimeMessage::Input(b"late".to_vec())),
            Err(TrySendError::Disconnected(RuntimeMessage::Input(bytes))) if bytes == b"late"
        ));
        assert!(matches!(
            mailbox.drain().as_slice(),
            [RuntimeMessage::ClearSelection]
        ));
    }
}
