use super::{Answer, json};
use crate::notify::{self, Kind, Said};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) enum Ask {
    /// What a look at storage may say, or `None` when it's nothing.
    Watched,
    /// Whether it was shown.
    Say {
        kind: Kind,
        tag: String,
        body: String,
    },
    /// Keeps when each was last said.
    Keep { said: Said },
}

impl Ask {
    pub(super) fn answer(self) -> Answer {
        match self {
            Self::Watched => json(&notify::watched()),
            Self::Say { kind, tag, body } => json(&notify::say(kind, tag, body)),
            Self::Keep { said } => json(&said.save()),
        }
    }
}
