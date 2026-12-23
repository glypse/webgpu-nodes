//! The frame tier of values: those the same for a whole frame, computed on
//! the CPU and fed to the passes that read them.

mod analysis;
mod block;
mod block_rate;
mod block_track;
mod lower;
mod program;
mod reuse;
mod upstream;

pub use analysis::*;
pub use block::{AudioInput, BlockTier, BlockTierError, lower_block_tier};
pub use block_rate::{BlockLink, BlockRates, Rate};
pub use block_track::{
    BlockTrack, LiveLayout, TrackError, analyse, analyse_project, array_taps, audio_samples,
    live_tier, uses_microphone,
};
pub use lower::*;
pub use program::*;
pub use reuse::{FrameReuse, Reusing};
