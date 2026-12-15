//! Damage and kill events.

use unchained_sdk::Chivalry2::TBL::*;
use crate::unchained::events::models::{Damage, GameEvent, Kill};
use crate::unchained::features::events::EVENT_SYSTEM;

#[unchained_macros_core::bind_func_detour(ATBLCharacter::OnKilled)]
pub(crate) unsafe fn on_killed_detour(
    this: *mut ATBLCharacter,
    damage_event: *const FDeathDamageTakenEvent,
) {
    if !this.is_null() && !damage_event.is_null() {
        let kill = unsafe { Kill::from_death_event(&*damage_event) };
        strace!("Kill: {} -> {} [{}] via {} ({:.2} dmg)",
            kill.killer.name, kill.victim.name, kill.kill_reason, kill.damage.source, kill.damage.amount);
        EVENT_SYSTEM.game_event_publisher.publish(GameEvent::KillEvent(kill));
    }
    unsafe { this.OnKilled(damage_event); }
}

#[unchained_macros_core::bind_func_detour(ATBLCharacter::OnDamageTaken)]
pub(crate) unsafe fn on_damage_taken_detour(
    this: *mut ATBLCharacter,
    damage_event: *const FDamageTakenEvent,
) {
    if !this.is_null() && !damage_event.is_null() {
        let hit = unsafe { Damage::from_damage_event(&*damage_event, this) };
        strace!("Damage: {} -> {} via {} ({:.2} dmg, type={})",
            hit.attacker.name, hit.victim.name, hit.damage.source, hit.damage.amount, hit.damage.attack_type);
        EVENT_SYSTEM.game_event_publisher.publish(GameEvent::DamageEvent(hit));
    }
    unsafe { this.OnDamageTaken(damage_event); }
}
