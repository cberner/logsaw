//! The guide that `logsaw help` prints. It is the reference for the formats of this version of
//! logsaw, which the Codex instructions point to instead of repeating it.

use clap::ValueEnum;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Topic {
    /// The format of expected filters, and how they match events
    Filters,
    /// The format of output/output.txt, and marking events as reviewed
    Output,
    /// The source types, and the fields and metadata of their events
    Sources,
}

impl Topic {
    pub fn text(self) -> &'static str {
        match self {
            Self::Filters => include_str!("filters.md"),
            Self::Output => include_str!("output.md"),
            Self::Sources => include_str!("sources.md"),
        }
    }
}

/// The list of topics, for the help without a topic.
pub fn topics() -> String {
    let mut text = String::from("Topics, shown with `logsaw help <topic>`:\n");
    for topic in Topic::value_variants() {
        let value = topic.to_possible_value().expect("no topic is hidden");
        let about = value
            .get_help()
            .map(ToString::to_string)
            .unwrap_or_default();
        text.push_str(&format!("  {:<9} {about}\n", value.get_name()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Filter;
    use crate::source::SourceConfig;

    /// The contents of the TOML code blocks of a topic.
    fn toml_blocks(topic: Topic) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut block: Option<String> = None;
        for line in topic.text().lines() {
            match (&mut block, line) {
                (None, "```toml") => block = Some(String::new()),
                (Some(_), "```") => blocks.extend(block.take()),
                (Some(block), line) => block.push_str(&format!("{line}\n")),
                (None, _) => {}
            }
        }
        blocks
    }

    #[test]
    fn examples_are_valid() {
        let filters = toml_blocks(Topic::Filters);
        assert_eq!(filters.len(), 1);
        for filter in filters {
            Filter::new(toml::from_str(&filter).unwrap()).unwrap();
        }
        let sources = toml_blocks(Topic::Sources);
        assert_eq!(sources.len(), 3);
        for source in sources {
            toml::from_str::<SourceConfig>(&source)
                .unwrap()
                .build()
                .unwrap();
        }
    }

    #[test]
    fn lists_every_topic() {
        assert_eq!(
            topics(),
            "Topics, shown with `logsaw help <topic>`:\n\
             \x20 filters   The format of expected filters, and how they match events\n\
             \x20 output    The format of output/output.txt, and marking events as reviewed\n\
             \x20 sources   The source types, and the fields and metadata of their events\n"
        );
        for topic in Topic::value_variants() {
            assert!(topic.text().starts_with("# "), "{topic:?}");
        }
    }
}
