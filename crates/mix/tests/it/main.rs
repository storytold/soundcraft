//! Integration tests, built as one test binary: each file is a module.

#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod automation_behind_delay;
mod aux_input_routing;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod aux_routing_order;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod bus_aux_interval;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod bypassed_insert_forgets;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod clip_effects_start;
mod clip_effects_tail;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod fidelity;
mod folder_solo;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod freeze;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod gate_look_ahead;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod hosted_plugin_automation;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod master_insert_latency;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod midi_clip_start;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod midi_past_clip;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod parallel_folder_pdc;
mod plugin_automation_steps;
mod plugin_start;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod prefader_sends;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod send_level_automation;
mod send_routing_coefficients;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod strip_mute_automation;
