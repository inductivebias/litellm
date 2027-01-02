/// The route a call came in on, each named as Python's `call_type` for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr, strum::VariantArray)]
pub enum CallType {
    #[strum(serialize = "acompletion")]
    Acompletion,
    #[strum(serialize = "anthropic_messages")]
    AnthropicMessages,
    #[strum(serialize = "aocr")]
    Aocr,
    #[strum(serialize = "aresponses")]
    Aresponses,
}
