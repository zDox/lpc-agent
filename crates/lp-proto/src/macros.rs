/// Defines an internally tagged (`type`) event enum with struct variants.
///
/// Each variant is given its wire name explicitly (`Variant = "wire_name" { fields }`);
/// the macro applies it as `#[serde(rename)]` and generates `kind()` from the same literal,
/// so the wire name and `kind()` cannot drift apart.
macro_rules! events {
    (
        $(#[$em:meta])*
        $name:ident {
            $(
                $(#[$vm:meta])*
                $var:ident = $kind:literal {
                    $( $(#[$fm:meta])* $f:ident : $t:ty ),* $(,)?
                }
            ),* $(,)?
        }
    ) => {
        $(#[$em])*
        #[derive(
            Debug, Clone, PartialEq,
            serde::Serialize, serde::Deserialize, schemars::JsonSchema,
        )]
        #[serde(tag = "type")]
        pub enum $name {
            $(
                $(#[$vm])*
                #[serde(rename = $kind)]
                $var { $( $(#[$fm])* $f: $t ),* },
            )*
        }

        impl $name {
            /// The wire name of this event type (the `type` tag).
            pub fn kind(&self) -> &'static str {
                match self {
                    $( Self::$var { .. } => $kind, )*
                }
            }
        }
    };
}
