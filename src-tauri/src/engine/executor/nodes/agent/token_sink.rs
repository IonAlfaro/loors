//! Groups streamed tokens into log lines, so the UI is not flooded.

use crate::engine::executor::run_state::EventEmitter;
use crate::engine::types::{EngineEvent, LogStreamKind, NodeStatusKind};

fn forward_lines(
    buf: &mut String,
    kind: &LogStreamKind,
    iter: u32,
    log: &impl Fn(u32, LogStreamKind, String),
) {
    while let Some(nl) = buf.find('\n') {
        let line = buf[..nl].trim_end().to_string();
        buf.drain(..=nl);
        if !line.trim().is_empty() {
            log(iter, kind.clone(), line);
        }
    }
    if buf.len() >= 140 {
        if let Some(sp) = buf.rfind(' ') {
            let chunk = buf[..sp].to_string();
            buf.drain(..=sp);
            if !chunk.trim().is_empty() {
                log(iter, kind.clone(), chunk);
            }
        }
    }
}

/// Turns the streamed tokens of one model call into node status events and
/// line-oriented log entries.
pub(super) struct TokenSink<'a, L: Fn(u32, LogStreamKind, String)> {
    pub(super) run_id: &'a str,
    pub(super) node_id: &'a str,
    pub(super) iter: u32,
    pub(super) step_tag: &'a str,
    pub(super) emit: &'a EventEmitter,
    pub(super) log: &'a L,
    token_line: String,
    thinking_line: String,
    notified_thinking: bool,
    notified_writing: bool,
}

impl<'a, L: Fn(u32, LogStreamKind, String)> TokenSink<'a, L> {
    pub(super) fn new(
        run_id: &'a str,
        node_id: &'a str,
        iter: u32,
        step_tag: &'a str,
        emit: &'a EventEmitter,
        log: &'a L,
    ) -> Self {
        Self {
            run_id,
            node_id,
            iter,
            step_tag,
            emit,
            log,
            token_line: String::new(),
            thinking_line: String::new(),
            notified_thinking: false,
            notified_writing: false,
        }
    }

    fn announce(&self, activity: &str) {
        (self.emit)(EngineEvent::NodeStatus {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            status: NodeStatusKind::Running,
            iteration: self.iter,
            message: Some(format!("{}: {activity}...", self.step_tag)),
        });
    }

    pub(super) fn push(&mut self, is_thinking: bool, tok: &str) {
        if is_thinking {
            if !self.notified_thinking {
                self.notified_thinking = true;
                self.announce("reasoning");
            }
            self.thinking_line.push_str(tok);
            forward_lines(
                &mut self.thinking_line,
                &LogStreamKind::Thinking,
                self.iter,
                self.log,
            );
        } else {
            if !self.notified_writing {
                self.notified_writing = true;
                self.announce("writing");
            }
            self.token_line.push_str(tok);
            forward_lines(
                &mut self.token_line,
                &LogStreamKind::Agent,
                self.iter,
                self.log,
            );
        }
    }

    /// Logs whatever is left in the line buffers once the stream has ended.
    pub(super) fn finish(&mut self) {
        if !self.thinking_line.trim().is_empty() {
            (self.log)(
                self.iter,
                LogStreamKind::Thinking,
                self.thinking_line.trim().to_string(),
            );
        }
        if !self.token_line.trim().is_empty() {
            (self.log)(
                self.iter,
                LogStreamKind::Agent,
                self.token_line.trim().to_string(),
            );
        }
    }
}
