//! The `Payload` enum: internally tagged by `game`, each game by `type`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::games::among_us::AmongUsEvent;
use crate::games::chained::ChainedEvent;
use crate::games::con::ConEvent;
use crate::games::core::CoreEvent;
use crate::games::cs2::Cs2Event;
use crate::games::lol::LolEvent;
use crate::games::manhunt::ManhuntEvent;
use crate::games::peak::PeakEvent;
use crate::games::tabg::TabgEvent;
use crate::games::trackmania::TrackmaniaEvent;

macro_rules! payload {
    ($( $var:ident($inner:ident) = $game:literal ),* $(,)?) => {
        /// Event payload. JSON: `{"game":"cs2","type":"kill", ...fields}`.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "game")]
        pub enum Payload {
            $(
                #[serde(rename = $game)]
                $var($inner),
            )*
        }

        impl Payload {
            /// The `game` tag, e.g. `"cs2"`.
            pub fn game(&self) -> &'static str {
                match self { $( Self::$var(_) => $game, )* }
            }

            /// The `type` tag, e.g. `"kill"`.
            pub fn kind(&self) -> &'static str {
                match self { $( Self::$var(e) => e.kind(), )* }
            }
        }

        $(
            impl From<$inner> for Payload {
                fn from(e: $inner) -> Self { Self::$var(e) }
            }
        )*
    };
}

payload! {
    Core(CoreEvent) = "core",
    Cs2(Cs2Event) = "cs2",
    Trackmania(TrackmaniaEvent) = "trackmania",
    Manhunt(ManhuntEvent) = "manhunt",
    AmongUs(AmongUsEvent) = "among_us",
    Tabg(TabgEvent) = "tabg",
    Peak(PeakEvent) = "peak",
    Chained(ChainedEvent) = "chained",
    Lol(LolEvent) = "lol",
    Con(ConEvent) = "con",
}
