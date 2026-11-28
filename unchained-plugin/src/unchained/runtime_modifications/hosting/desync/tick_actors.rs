//! Tick-actor desync patches.

use crate::unchained::tools::hook_globals::cli_args;
use unchained_sdk::Chivalry2::TBL::TBLCharacterAnimInstance::TickActor;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::GameFramework::CharacterMovementComponent::UCharacterMovementComponent__MoveAutonomous;
use unchained_macros_core::{register_patch, Patch};

// Preserve existing bytes and activation. An older build identifies the target
// as StartAttack; the intended behavior of this legacy patch needs validation.
#[register_patch(TickActor, || cli_args().tick_actor_patch)]
static SKIP_TICK_ACTOR: Patch = Patch::nop(0x73, 6);

// The earlier 0x2f9/EB variant is superseded by this jump to the return.
#[register_patch(UCharacterMovementComponent__MoveAutonomous, || cli_args().tick_actor_patch)]
static SKIP_AUTONOMOUS_MOVEMENT: Patch = Patch::bytes(0x2f6, &[0xE9, 0xBE, 0x0, 0x0, 0x0, 0x90]);
