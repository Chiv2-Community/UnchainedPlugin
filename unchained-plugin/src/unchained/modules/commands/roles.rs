use clap::Parser;

#[derive(Parser)]
pub enum RoleCommand {
    #[command(name = "add-role")]
    Add { role: String, playfabid: String },
    #[command(name = "remove-role")]
    Remove { role: String, playfabid: String },
}

impl RoleCommand {
    pub fn into_parts(self) -> (bool, String, String) {
        match self {
            Self::Add { role, playfabid } => (true, role, playfabid),
            Self::Remove { role, playfabid } => (false, role, playfabid),
        }
    }
}
