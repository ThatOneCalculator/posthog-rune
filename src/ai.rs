//! Feedback for existing AI traces uses ordinary analytics capture, as in posthog-js.
use crate::Analytics;
use crate::stateful::{Capture, CaptureOutcome};

impl Analytics {
    /// Attach written feedback to an existing AI trace. Use the same
    /// `$ai_trace_id` as the generation. Feedback is sent as supplied.
    pub fn capture_trace_feedback(
        &self,
        trace_id: impl ToString,
        feedback: impl Into<String>,
    ) -> CaptureOutcome {
        let mut event = Capture::new("$ai_feedback");
        event
            .properties
            .insert("$ai_trace_id".into(), trace_id.to_string().into());
        event
            .properties
            .insert("$ai_feedback_text".into(), feedback.into().into());
        self.capture(event)
    }

    /// Attach a named metric to an existing AI trace. Like posthog-js,
    /// this sends the trace ID and value as strings, including numbers and booleans.
    pub fn capture_trace_metric(
        &self,
        trace_id: impl ToString,
        name: impl Into<String>,
        value: impl ToString,
    ) -> CaptureOutcome {
        let mut event = Capture::new("$ai_metric");
        event
            .properties
            .insert("$ai_trace_id".into(), trace_id.to_string().into());
        event
            .properties
            .insert("$ai_metric_name".into(), name.into().into());
        event
            .properties
            .insert("$ai_metric_value".into(), value.to_string().into());
        self.capture(event)
    }
}
