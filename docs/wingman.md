# Wingman in SoundCraft

Enable **Preferences → Display → Show Wingman pane**, then select **Wingman** on the Edit toolbar or Mix ribbon. Use `@session` to include the sample rate and playhead.

From this app checkout, run `cargo build --release`. Cargo includes Wingman when `../craft-ai-integrations/integrations/wingman` is present; without it the same command builds the regular app. No feature flag, model server, or prebuilt Wingman binary is required to build.

The companion checkout contains this editor’s tool guide at `integrations/wingman/editors/soundcraft/docs/wingman.md`.
