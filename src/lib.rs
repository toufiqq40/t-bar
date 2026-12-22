//! T-BAR core library: pure logic that does not touch Windows APIs,
//! so it can be unit-tested anywhere with `cargo test`.

pub mod anim;
pub mod audio;
pub mod autostart;
pub mod event_bus;
pub mod forms;
pub mod gamepad;
pub mod hidhide;
pub mod icon_gen;
pub mod icon_png;
pub mod launch_plan;
pub mod model;
pub mod overlay_state;
pub mod overlay_tools;
pub mod process_mgr;
pub mod session_clock;
pub mod startup;
pub mod state;
pub mod storage;
pub mod suspend_journal;
pub mod text_input;
pub mod ui_logic;

#[cfg(test)]
pub(crate) mod testutil;
