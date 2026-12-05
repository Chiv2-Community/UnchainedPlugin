use clap::Parser;

// Strip permission metadata before handing the declaration to clap.
macro_rules! role_commands {
    ($(#[command(name = $name:literal, role = $required:literal)]
        $variant:ident { $($field:ident: $ty:ty),+ $(,)? }),+ $(,)?) => {
        #[derive(Parser)]
        pub enum RoleCommand {
            $(#[command(name = $name)]
            $variant { $($field: $ty),+ }),+
        }

        impl RoleCommand {
            pub fn recognizes(name: &str) -> bool {
                matches!(name, $($name)|+)
            }

            pub fn required_role(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => $required),+
                }
            }
        }
    };
}

role_commands! {
    #[command(name = "add-role", role = "superadmin")]
    Add { role: String, playfabid: String },
    #[command(name = "remove-role", role = "superadmin")]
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
