use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Feed {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub format: String,
    pub version: u32,
    pub updated: String,
    pub source: String,
    pub decks: Vec<FeedDeck>,
}

#[derive(Debug, Serialize)]
pub struct FeedDeck {
    pub name: String,
    pub author: String,
    pub colors: Vec<String>,
    pub tags: Vec<String>,
    pub main: Vec<DeckEntry>,
    pub sideboard: Vec<DeckEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commander: Option<Vec<CommanderEntry>>,
    /// CR 702.139a: The declared companion card name (lives outside the game).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub companion: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DeckEntry {
    pub count: u32,
    pub name: String,
    #[serde(flatten)]
    pub printing: Printing,
}

/// A commander row: a bare name, or an object when the source names a printing.
#[derive(Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CommanderEntry {
    Name(String),
    Printed {
        name: String,
        #[serde(flatten)]
        printing: Printing,
    },
}

impl From<DeckEntry> for CommanderEntry {
    fn from(DeckEntry { name, printing, .. }: DeckEntry) -> Self {
        if printing == Printing::default() {
            Self::Name(name)
        } else {
            Self::Printed { name, printing }
        }
    }
}

/// The printing a source names for a card. Serializes to the `sourcePrinting`
/// and `finishIntent` fields of `DeckEntry` in `client/src/services/deckParser.ts`.
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Printing {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_printing: Option<SourcePrinting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_intent: Option<FinishIntent>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePrinting {
    /// Lowercase Scryfall set code.
    pub set_code: String,
    /// Absent when the source names only the set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collector_number: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FinishIntent {
    Foil,
    Etched,
    Surge,
}
