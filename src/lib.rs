//! Custom Scenario+: Map Default in the Custom Scenario screen's race list and Random in its
//! tileset list. `model` and `logfiles` are pure and tested everywhere; the game-facing layer and the
//! debug log writer are 32-bit Windows only, like the game.

pub mod logfiles;
pub mod model;

#[cfg(target_arch = "x86")]
mod debuglog;
#[cfg(target_arch = "x86")]
mod plugin;
