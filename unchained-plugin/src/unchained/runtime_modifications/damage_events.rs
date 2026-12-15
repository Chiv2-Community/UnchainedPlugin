//! Damage and kill events.

use unchained_sdk::Chivalry2::TBL::*;
use crate::unchained::events::combat::{CombatActor, DamageSource};
use crate::unchained::events::models::{Damage, GameEvent, Kill};
use crate::unchained::features::events::EVENT_SYSTEM;

#[unchained_macros_core::bind_func_detour(ATBLCharacter::OnKilled)]
pub(crate) unsafe fn on_killed_detour(
    this: *mut ATBLCharacter,
    damage_event: *const FDeathDamageTakenEvent,
) {
    if this.is_null() || damage_event.is_null() {
        unsafe {
            this.OnKilled(damage_event);
        }
        return;
    }
    let death_event = unsafe { &*damage_event };
    let damage_taken = &death_event.damage_taken;

    // Native callbacks provide live events and objects on the game thread.
    let (victim, killers, source) = unsafe {
        (
            CombatActor::victim_from_damage_event(damage_taken)
                .unwrap_or_else(|| CombatActor::new("UnknownVictim".into(), false)),
            CombatActor::killers_from_death_event(death_event),
            DamageSource::from_damage_event(damage_taken),
        )
    };
    let mut killers = killers.into_iter();
    let killer = killers.next()
        .unwrap_or_else(|| CombatActor::new("UnknownKiller".into(), false));

    let kill_reason = death_event.kill_reason.as_str();

    strace!(
        "Kill: {} -> {} [{}] via {} ({:.2} dmg)",
        killer.name,
        victim.name,
        kill_reason,
        source.source,
        source.amount
    );

    EVENT_SYSTEM
        .game_event_publisher
        .publish(GameEvent::KillEvent(Kill {
            killer,
            victim,
            other_killers: killers.collect(),
            kill_reason,
            random_seed: death_event.random_seed,
            dead_character_id: death_event.dead_character_id,
            attach_to_projectile: death_event.b_attach_to_projectile,
            damage: source,
        }));

    unsafe {
        this.OnKilled(damage_event);
    }
}

#[unchained_macros_core::bind_func_detour(ATBLCharacter::OnDamageTaken)]
pub(crate) unsafe fn on_damage_taken_detour(
    this: *mut ATBLCharacter,
    damage_event: *const FDamageTakenEvent,
) {
    if this.is_null() || damage_event.is_null() {
        unsafe {
            this.OnDamageTaken(damage_event);
        }
        return;
    }

    let damage_taken = unsafe { &*damage_event };
    // Native callbacks provide live events and objects on the game thread.
    let (attacker, victim, source) = unsafe {
        (
            CombatActor::killer_from_damage_event(damage_taken)
                .unwrap_or_else(|| CombatActor::new("UnknownAttacker".into(), false)),
            CombatActor::victim_from_damage_event(damage_taken)
                .or_else(|| CombatActor::from_actor(this.cast()))
                .unwrap_or_else(|| CombatActor::new("UnknownVictim".into(), false)),
            DamageSource::from_damage_event(damage_taken),
        )
    };

    strace!(
        "Damage: {} -> {} via {} ({:.2} dmg, type={})",
        attacker.name,
        victim.name,
        source.source,
        source.amount,
        source.attack_type
    );

    EVENT_SYSTEM
        .game_event_publisher
        .publish(GameEvent::DamageEvent(Damage {
            attacker,
            victim,
            damage: source,
        }));

    unsafe {
        this.OnDamageTaken(damage_event);
    }
}
