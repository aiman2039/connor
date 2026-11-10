//! `layer`, `tag`, and the root rules `layers a > b > c` and `tag x never tag y`.

use super::parser::SpecParser;
use super::{Named, TagRule};

/// The layer and tag lines of one spec, while it is parsed.
#[derive(Default)]
pub(super) struct LayerDraft {
    pub layer: Option<Named>,
    pub tags: Vec<Named>,
    pub layers: Vec<Named>,
    pub tag_rules: Vec<TagRule>,
    /// Line of the `layers` statement.
    layers_line: Option<usize>,
}

impl LayerDraft {
    /// True for the keywords this draft reads.
    pub fn owns(keyword: &str) -> bool {
        matches!(keyword, "layer" | "layers" | "tag")
    }

    /// One `layer`, `layers` or `tag` line; `Err` is the message.
    pub fn line(&mut self, line: usize, keyword: &str, rest: &str) -> Result<(), String> {
        match keyword {
            "layer" => self.layer(line, rest),
            "layers" => self.order(line, rest),
            _ => match rest.split_once(" never tag ") {
                Some((from, to)) => self.rule(line, from.trim(), to.trim()),
                None => self.tags(line, rest),
            },
        }
    }

    fn layer(&mut self, line: usize, rest: &str) -> Result<(), String> {
        if !SpecParser::is_name(rest) {
            return Err("expected `layer <name>` (letters, digits, `_`, `-`)".to_string());
        }
        if self.layer.is_some() {
            return Err("`layer` appears twice".to_string());
        }
        self.layer = Some(Named {
            name: rest.to_string(),
            line,
        });
        Ok(())
    }

    fn order(&mut self, line: usize, rest: &str) -> Result<(), String> {
        if self.layers_line.is_some() {
            return Err("`layers` appears twice".to_string());
        }
        let names: Vec<&str> = rest.split('>').map(str::trim).collect();
        if names.len() < 2 || !names.iter().all(|n| SpecParser::is_name(n)) {
            return Err("expected `layers <top> > <next> > …` with two or more names".to_string());
        }
        for (i, name) in names.iter().enumerate() {
            if names[..i].contains(name) {
                return Err(format!("layer `{name}` appears twice in `layers`"));
            }
        }
        self.layers_line = Some(line);
        self.layers = names
            .into_iter()
            .map(|name| Named {
                name: name.to_string(),
                line,
            })
            .collect();
        Ok(())
    }

    fn rule(&mut self, line: usize, from: &str, to: &str) -> Result<(), String> {
        if !SpecParser::is_name(from) || !SpecParser::is_name(to) {
            return Err("expected `tag <name> never tag <name>`".to_string());
        }
        self.tag_rules.push(TagRule {
            from: from.to_string(),
            to: to.to_string(),
            line,
        });
        Ok(())
    }

    fn tags(&mut self, line: usize, rest: &str) -> Result<(), String> {
        let names: Vec<&str> = rest.split(',').map(str::trim).collect();
        if !names.iter().all(|n| SpecParser::is_name(n)) {
            return Err(
                "expected `tag <name>, <name>` or, in the root, `tag <name> never tag <name>`"
                    .to_string(),
            );
        }
        for name in names {
            if self.tags.iter().any(|t| t.name == name) {
                return Err(format!("`tag {name}` appears twice"));
            }
            self.tags.push(Named {
                name: name.to_string(),
                line,
            });
        }
        Ok(())
    }

    /// Errors as `(line, message)`: the root rules belong to the root component only.
    pub fn errors(&self, component: &str) -> Vec<(usize, String)> {
        if component == "." {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(line) = self.layers_line {
            out.push((
                line,
                "`layers` is only valid in the root component".to_string(),
            ));
        }
        for rule in &self.tag_rules {
            out.push((
                rule.line,
                "`tag … never tag …` is only valid in the root component".to_string(),
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::spec::SpecParser;

    #[test]
    fn root_rules_and_component_layer_and_tags() {
        let root = SpecParser::parse_dsl(
            "component .\nlayers app > service > infra\ntag ui never tag infra\nlayer app\n",
            ".",
        )
        .unwrap();
        let names: Vec<&str> = root.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["app", "service", "infra"]);
        assert_eq!(root.tag_rules[0].from, "ui");
        assert_eq!(root.tag_rules[0].to, "infra");
        assert_eq!(root.tag_rules[0].line, 3);
        assert_eq!(root.layer.as_ref().unwrap().name, "app");

        let child =
            SpecParser::parse_dsl("component a\nlayer service\ntag ui, web\n", "a").unwrap();
        assert_eq!(child.layer.unwrap().line, 2);
        let tags: Vec<&str> = child.tags.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(tags, ["ui", "web"]);
    }

    #[test]
    fn bad_lines_are_errors() {
        let errors = |text: &str, folder: &str| {
            SpecParser::parse_dsl(text, folder)
                .unwrap_err()
                .into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
        };
        assert!(errors("component a\nlayers x > y\n", "a")[0].contains("only valid in the root"));
        assert!(
            errors("component a\ntag x never tag y\n", "a")[0].contains("only valid in the root")
        );
        assert!(errors("component a\nlayer x\nlayer y\n", "a")[0].contains("twice"));
        assert!(errors("component .\nlayers x\n", ".")[0].contains("two or more"));
        assert!(errors("component .\nlayers x > x\n", ".")[0].contains("twice"));
        assert!(errors("component a\nlayer two words\n", "a")[0].contains("layer <name>"));
        assert!(errors("component a\ntag a, a\n", "a")[0].contains("twice"));
    }
}
