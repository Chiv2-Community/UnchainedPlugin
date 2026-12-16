use unchained_log4rs::sinfo;
use UnchainedPlugin::unchained::{
    events::{
        combat::{CombatActor, DamageSource},
        models::{ActorIdentity, ChatSource, CommandActor, CommandSource, GameChatMessage, GameEvent, Kill},
    },
    features::{discord::{initialize_discord_system, DiscordConfig}, events::EVENT_SYSTEM},
    logging::init_logging,
    tools::command_parser::parse_command,
};
use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;
use std::io::{self, Write};

fn main() {
    init_logging(None, None).expect("Failed to initialize logging");
    let channel = serenity::all::ChannelId::new(1);
    initialize_discord_system(DiscordConfig {
        bot_token: "YOUR_TOKEN_HERE".into(),
        dashboard_channel_id: Some(channel),
        general_chat_channel_id: Some(channel),
        admin_notification_channel_id: Some(channel),
        event_log_channel_id: Some(channel),
        ..Default::default()
    });

    sinfo!("Discord Mock Server Started!");
    sinfo!("Commands: join <name>, kill <killer> <victim>, chat <msg>, dchat <command>, exit");

    let mut input = String::new();
    loop {
        print!("> ");
        io::stdout().flush().unwrap();
        input.clear();
        if io::stdin().read_line(&mut input).unwrap() == 0 { break; }
        let line = input.trim();
        let words: Vec<_> = line.split_whitespace().collect();
        let event = match words.as_slice() {
            ["exit"] => break,
            ["join", name] => GameEvent::JoinEvent(name.to_string()),
            ["kill", killer, victim] => GameEvent::KillEvent(Kill {
                killer: CombatActor::new(killer.to_string(), false),
                victim: CombatActor::new(victim.to_string(), false),
                other_killers: vec![],
                kill_reason: "Damage",
                random_seed: 0,
                dead_character_id: 0,
                attach_to_projectile: false,
                damage: DamageSource { amount: 50.0, source: "MockSword".into(), attack_type: "Slash" },
            }),
            ["chat", message @ ..] => GameEvent::GameChatMessageEvent(GameChatMessage {
                chat_source: ChatSource::Player { channel: EChatType::Admin, faction: None },
                sender: "MockPlayer".into(),
                message: message.join(" "),
            }),
            ["dchat", ..] => {
                let Some(command) = parse_command(line["dchat".len()..].trim_start()) else { continue };
                let actor = CommandActor {
                    display_name: "MockDiscUser".into(),
                    identity: ActorIdentity::DiscordUser { user_id: 1234, channel_id: channel.get(), roles: vec![] },
                };
                GameEvent::CommandExecutedEvent(command.into_request(actor, CommandSource::Discord))
            }
            _ => {
                println!("Unknown command. Try 'join Arthur'");
                continue;
            }
        };
        EVENT_SYSTEM.game_event_publisher.publish(event);
    }
}
