// Keep role metadata in the same declaration as the parser, without passing it to clap.
#[cfg(feature = "server_registration")]
macro_rules! declare_commands {
    ($(#[$enum_attr:meta])* $vis:vis enum $enum:ident {
        $(#[command(name = $name:literal $(, role = $required:literal)?)]
            $variant:ident { $($(#[$field_attr:meta])* $field:ident: $ty:ty),+ $(,)? }),+ $(,)?
    }) => {
        #[derive(clap::Parser)]
        $(#[$enum_attr])*
        $vis enum $enum {
            $(#[command(name = $name)]
            $variant { $($(#[$field_attr])* $field: $ty),+ }),+
        }

        impl $enum {
            pub fn recognizes(name: &str) -> bool {
                matches!(name, $($name)|+)
            }

            pub fn required_role(&self) -> Option<&'static str> {
                match self {
                    $(Self::$variant { .. } => $crate::unchained::modules::commands::declare_commands!(@role $($required)?)),+
                }
            }
        }
    };
    (@role $role:literal) => { Some($role) };
    (@role) => { None };
}

#[cfg(feature = "server_registration")]
pub(crate) use declare_commands;

#[cfg(all(test, feature = "server_registration"))]
mod tests {
    use clap::Parser;

    declare_commands! {
        enum Example {
            #[command(name = "open")]
            Open { name: String },
            #[command(name = "restricted", role = "admin")]
            Restricted { name: String },
        }
    }

    #[test]
    fn role_metadata_is_optional_and_does_not_change_parsing() {
        let open = Example::try_parse_from(["example", "open", "one"]).unwrap();
        let restricted = Example::try_parse_from(["example", "restricted", "two"]).unwrap();
        assert!(Example::recognizes("open"));
        assert!(Example::recognizes("restricted"));
        assert!(!Example::recognizes("missing"));
        assert_eq!(open.required_role(), None);
        assert_eq!(restricted.required_role(), Some("admin"));
        assert!(matches!(open, Example::Open { name } if name == "one"));
        assert!(matches!(restricted, Example::Restricted { name } if name == "two"));
    }
}
