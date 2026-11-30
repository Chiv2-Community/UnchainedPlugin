//! Plugin desync patch for UNetDriver::GetNetMode.

use crate::unchained::tools::hook_globals::cli_args;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::Engine::NetDriver::UNetDriver__GetNetMode;
use unchained_macros_core::{register_patch, Patch};

#[register_patch(UNetDriver__GetNetMode, || cli_args().apply_desync_patch)]
static FORCE_SERVER_NET_MODE: Patch = Patch::bytes(0, &[0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3]);
