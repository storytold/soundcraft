//! Native Wingman UI and agent runtime, shared by the ArtCraft document editors.
pub mod commands;
mod wingman;
pub use wingman::{
    Host, Suggestions, Tool, Wingman, assistant_parts, compact, mcp, mermaid, message_math, message_parts, pixels, provider, set_config_dir, snap,
};

/// Translation supplied by a host rendering Wingman controls in its own interface.
pub trait Labels: Copy {
    fn tr(self, key: &str) -> &str;
}

/// Idempotently enable decoding of embedded image assets in the host context.
pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
}

/// The approved Wingman ribbon artwork, embedded without a network or filesystem lookup.
pub fn icon() -> egui::ImageSource<'static> {
    egui::include_image!("../artcraft-ai-256.png")
}

mod i18n {
    #[derive(Clone, Copy)]
    pub(crate) struct Language;
    impl crate::Labels for Language {
        fn tr(self, key: &str) -> &str {
            key
        }
    }
}
