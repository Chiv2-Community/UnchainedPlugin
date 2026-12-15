use serenity::all::UserId;
use unchained_log4rs::sinfo;
use UnchainedPlugin::unchained::features::discord::DiscordConfig;
use UnchainedPlugin::unchained::events::combat::{CombatActor, DamageSource};
use UnchainedPlugin::unchained::events::models::{GameChatMessage, Join, Kill, GameEvent, ChatSource, NativeChat, CommandActor, CommandSource, CommandExecuted, Damage};
use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;
use UnchainedPlugin::unchained::features::events::EVENT_SYSTEM;
use UnchainedPlugin::unchained::logging::init_logging;
use std::io::{self, Write};
use UnchainedPlugin::unchained::features::discord::initialize_discord_system;

fn main() {
    init_logging(None, None).expect("Failed to initialize logging");
    sinfo!("Discord Mock Server Starting!");
    
    let config = DiscordConfig {
        bot_token: "YOUR_TOKEN_HERE".to_string(),
        moderator_mention_role_id: None,
        role_map: vec![],
        dashboard_channel_id: Some(serenity::all::ChannelId::new(1)),
        general_chat_channel_id: Some(serenity::all::ChannelId::new(1)),
        admin_notification_channel_id: Some(serenity::all::ChannelId::new(1)),
        event_log_channel_id: Some(serenity::all::ChannelId::new(1)),
        mention_on_admin: true,
    };

    let config = initialize_discord_system(config);

    sinfo!("Discord Mock Server Started!");
    sinfo!("Commands: join <name>, kill <killer> <victim>, chat <msg>, exit");

    loop {
        print!("> ");
        io::stdout().flush().unwrap();

        let mut input = String::new();
        io::stdin().read_line(&mut input).unwrap();
        let parts: Vec<&str> = input.trim().split_whitespace().collect();

        match parts.as_slice() {
            ["join", name] => {
                EVENT_SYSTEM.game_event_publisher.publish(GameEvent::JoinEvent(Join { name: name.to_string() }));
            }
            ["kill", k, v] => {
                EVENT_SYSTEM.game_event_publisher.publish(GameEvent::KillEvent(Kill {
                    killer: CombatActor::new(k.to_string(), false),
                    victim: CombatActor::new(v.to_string(), false),
                    killers: vec![CombatActor::new(k.to_string(), false)],
                    kill_reason: "Damage".to_string(),
                    random_seed: 0,
                    dead_character_id: 0,
                    attach_to_projectile: false,
                    source: Damage {
                        attacker: k.to_string(),
                        victim: v.to_string(),
                        attacker_actor: CombatActor::new(k.to_string(), false),
                        victim_actor: CombatActor::new(v.to_string(), false),
                        damage: DamageSource {
                            amount: 50.0,
                            source: "MockSword".to_string(),
                            attack_type: "Slash",
                        },
                    }
                }));
            }
            ["chat", ..] => {
                let msg = parts[1..].join(" ");
                EVENT_SYSTEM.game_event_publisher.publish(GameEvent::GameChatMessageEvent(GameChatMessage {
                    chat_source: ChatSource::Native(NativeChat::Player {
                        channel: EChatType::Admin,
                        faction: None,
                    }),
                    sender: "MockPlayer".to_string(), 
                    message: msg,
                }));
            }
            ["dchat", ..] => {
                let msg = parts[1..].join(" ");
                let parts: Vec<String> = msg.split_whitespace().map(|s| s.to_string()).collect();
                let name = parts.get(0).cloned().unwrap_or_default();
                let args = if parts.len() > 1 { parts[1..].to_vec() } else { vec![] };
                
                EVENT_SYSTEM.game_event_publisher.publish(GameEvent::CommandExecutedEvent(CommandExecuted {
                    name,
                    args,
                    raw_args: msg,
                    actor: CommandActor::from_discord(
                        UserId::new(std::num::NonZeroU64::new(1234).unwrap().into()),
                        "MockDiscUser".into(),
                        &[],
                        config
                    ),
                    source: CommandSource::Discord,
                }));
            }
            ["exit"] => break,
            _ => println!("Unknown command. Try 'join Arthur'"),
        }
    }
}
