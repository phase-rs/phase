use serde::{Deserialize, Serialize};

use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

/// Ordered public answers for this resolving instruction. The same permanent
/// may occur more than once, and a player can explicitly decline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PublicZoneChoices(Vec<PublicZoneChoice>);

impl PublicZoneChoices {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains_object(&self, id: ObjectId) -> bool {
        self.0.iter().any(|answer| {
            answer
                .chosen
                .iter()
                .chain(&answer.additional_cards)
                .any(|card| card.id == id)
        })
    }

    pub(crate) fn answering_players(&self) -> impl Iterator<Item = PlayerId> + '_ {
        self.0.iter().map(|answer| answer.player)
    }

    pub(crate) fn push(&mut self, answer: PublicZoneChoice) {
        self.0.push(answer);
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicZoneChoice {
    pub player: PlayerId,
    pub chosen: Option<PublicZoneObject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_cards: Vec<PublicZoneObject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicZoneObject {
    pub id: ObjectId,
    pub public_name: Option<String>,
}
