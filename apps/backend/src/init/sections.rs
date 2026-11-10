//! The section template of a `.connor.md` (#534): fixed headings before the block, in
//! this order: Overview, Interface, Invariants, Side effects, Verification, Notes for
//! agents. A model writes Overview, Side effects and Notes for agents. Interface (from
//! `expose` and `connor-api.json`), Invariants (from the block's `holds` and `unverified`
//! lines) and Verification (from `checks` in `.connor.jsonc`) are generated between
//! `<!-- connor:<name> -->` and `<!-- /connor:<name> -->` markers, so a later run replaces
//! them and keeps hand-written text.

use std::path::Path;

use crate::api::{ApiBaseline, ApiHelpers};
use crate::scope::ScopeHelpers;
use crate::spec::{Evidence, Spec};

/// The headings, in order.
pub const SECTION_HEADINGS: [&str; 6] = [
    "Overview",
    "Interface",
    "Invariants",
    "Side effects",
    "Verification",
    "Notes for agents",
];

/// Public items the Interface section lists at most.
const MAX_ITEMS: usize = 12;

/// The model's text for the sections it writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SectionProse {
    pub overview: String,
    pub side_effects: String,
    pub notes: String,
}

/// The text of the generated sections, without markers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GeneratedSections {
    pub interface: String,
    pub invariants: String,
    pub verification: String,
}

impl GeneratedSections {
    fn parts(&self) -> [(&'static str, &str); 3] {
        [
            ("interface", self.interface.as_str()),
            ("invariants", self.invariants.as_str()),
            ("verification", self.verification.as_str()),
        ]
    }
}

pub struct SectionHelpers;

impl SectionHelpers {
    /// Blocking (reads `connor-api.json` and `.connor.jsonc`): the generated sections for
    /// `spec`, the block as it will be written.
    pub fn generated(workspace_root: &Path, spec: &Spec) -> GeneratedSections {
        let api = ApiHelpers::read(workspace_root).ok().flatten();
        let checks = ScopeHelpers::read_connor_meta(workspace_root, &spec.component)
            .ok()
            .flatten()
            .map(|meta| meta.checks)
            .unwrap_or_default();
        GeneratedSections {
            interface: Self::interface(spec, api.as_ref()),
            invariants: Self::invariants(spec),
            verification: Self::verification(spec, &checks),
        }
    }

    /// The Markdown before the block: the title, then every section in order.
    pub fn before(title: &str, prose: &SectionProse, generated: &GeneratedSections) -> String {
        let written = |text: &str| {
            let text = text.trim();
            if text.is_empty() {
                "None known.".to_string()
            } else {
                text.to_string()
            }
        };
        let [interface, invariants, verification] = generated.parts();
        let bodies = [
            written(&prose.overview),
            Self::marked(interface.0, interface.1),
            Self::marked(invariants.0, invariants.1),
            written(&prose.side_effects),
            Self::marked(verification.0, verification.1),
            written(&prose.notes),
        ];
        let mut out = format!("# {}\n", title.trim());
        for (heading, body) in SECTION_HEADINGS.iter().zip(bodies) {
            out.push_str(&format!("\n## {heading}\n\n{body}\n"));
        }
        out
    }

    /// True when the text has every section heading (in any order) before its block.
    pub fn is_filled(text: &str) -> bool {
        let prose = text.split("```connor").next().unwrap_or_default();
        SECTION_HEADINGS.iter().all(|heading| {
            prose
                .lines()
                .any(|line| line.trim_end() == format!("## {heading}"))
        })
    }

    /// `text` with the content between each pair of markers replaced by `generated`;
    /// `None` when nothing changes or a marker pair is missing.
    pub fn refresh(text: &str, generated: &GeneratedSections) -> Option<String> {
        let mut out = text.to_string();
        for (name, body) in generated.parts() {
            let (open, close) = Self::markers(name);
            let start = out.find(&open)?;
            let end = start + out[start..].find(&close)? + close.len();
            out.replace_range(start..end, &Self::marked(name, body));
        }
        (out != text).then_some(out)
    }

    fn markers(name: &str) -> (String, String) {
        (
            format!("<!-- connor:{name} -->"),
            format!("<!-- /connor:{name} -->"),
        )
    }

    fn marked(name: &str, body: &str) -> String {
        let (open, close) = Self::markers(name);
        format!("{open}\n{}\n{close}", body.trim_end())
    }

    fn interface(spec: &Spec, api: Option<&ApiBaseline>) -> String {
        let mut out = if spec.expose.is_empty() {
            "No `expose` list: other components may use every public item.".to_string()
        } else {
            let names: Vec<String> = spec
                .expose
                .iter()
                .map(|e| format!("`{}`", e.name))
                .collect();
            format!(
                "Other components may use only these (`expose`): {}.",
                names.join(", ")
            )
        };
        let items = api
            .and_then(|api| api.components.get(&spec.component))
            .map(Vec::as_slice)
            .unwrap_or_default();
        if items.is_empty() {
            out.push_str("\n\nNo public Rust items in `connor-api.json`.");
            return out;
        }
        out.push_str(&format!(
            "\n\nPublic Rust items in `connor-api.json`: {} (`connor api diff` shows changes).\n",
            items.len()
        ));
        for item in items.iter().take(MAX_ITEMS) {
            out.push_str(&format!("\n- `{}`", item.signature));
        }
        if items.len() > MAX_ITEMS {
            out.push_str(&format!("\n- … {} more", items.len() - MAX_ITEMS));
        }
        out
    }

    fn invariants(spec: &Spec) -> String {
        let mut lines: Vec<String> = spec
            .holds
            .iter()
            .map(|holds| {
                let tests: Vec<String> = holds
                    .by
                    .iter()
                    .map(|e| format!("`{}`", Evidence::text(e)))
                    .collect();
                if tests.is_empty() {
                    format!("- {} (no test yet)", holds.text)
                } else {
                    format!("- {} (proved by {})", holds.text, tests.join(", "))
                }
            })
            .collect();
        lines.extend(
            spec.unverified
                .iter()
                .map(|u| format!("- {} (unverified: {})", u.text, u.reason)),
        );
        if lines.is_empty() {
            "No `holds` or `unverified` lines in the block yet.".to_string()
        } else {
            format!("From the block below:\n\n{}", lines.join("\n"))
        }
    }

    fn verification(spec: &Spec, checks: &[crate::scope::ComponentCheck]) -> String {
        let mut out = if checks.is_empty() {
            "No component checks in `.connor.jsonc`.".to_string()
        } else {
            let mut text =
                "Component checks (`.connor.jsonc`), run when an agent turn writes here:\n"
                    .to_string();
            for check in checks {
                text.push_str(&format!(
                    "\n- `{}` (timeout {} s)",
                    check.command.join(" "),
                    check.timeout_secs.unwrap_or(300)
                ));
            }
            text
        };
        if spec.holds.iter().any(|h| !h.by.is_empty()) {
            out.push_str("\n\n`connor check --evidence` runs the `by` tests of the `holds` lines.");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    const BLOCK: &str = "```connor\ncomponent a\nexpose Run\nholds \"Runs once\"\n  by a.tests::runs_once\nunverified \"Never panics\" reason \"proposed by model\"\n```\n";

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("init-sections");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(
            dir.join("a/.connor.jsonc"),
            r#"{ "title": "A", "checks": [{ "command": ["cargo", "test", "-p", "a"], "timeoutSecs": 60 }] }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("connor-api.json"),
            r#"{ "v": 1, "components": { "a": [{ "path": "a", "kind": "Function", "name": "run", "signature": "pub fn run()" }] } }"#,
        )
        .unwrap();
        dir
    }

    fn prose() -> SectionProse {
        SectionProse {
            overview: "Does a.".into(),
            side_effects: String::new(),
            notes: "- Keep it small.".into(),
        }
    }

    #[test]
    fn before_has_every_heading_in_order_with_generated_parts() {
        let dir = repo();
        let spec = SpecParser::parse(BLOCK, "a").unwrap();
        let generated = SectionHelpers::generated(&dir, &spec);
        let text = SectionHelpers::before("A", &prose(), &generated);
        let positions: Vec<usize> = SECTION_HEADINGS
            .iter()
            .map(|h| text.find(&format!("\n## {h}\n")).unwrap())
            .collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{text}");
        for want in [
            "# A\n",
            "Other components may use only these (`expose`): `Run`.",
            "- `pub fn run()`",
            "- Runs once (proved by `a.tests::runs_once`)",
            "- Never panics (unverified: proposed by model)",
            "## Side effects\n\nNone known.\n",
            "- `cargo test -p a` (timeout 60 s)",
            "`connor check --evidence`",
        ] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        assert!(SectionHelpers::is_filled(&format!("{text}\n{BLOCK}")));
        assert!(!SectionHelpers::is_filled(&format!(
            "# A\n\n## Overview\n\n{BLOCK}"
        )));
    }

    #[test]
    fn refresh_replaces_only_the_marked_parts() {
        let dir = repo();
        let spec = SpecParser::parse(BLOCK, "a").unwrap();
        let generated = SectionHelpers::generated(&dir, &spec);
        let text = format!(
            "{}\n{BLOCK}",
            SectionHelpers::before("A", &prose(), &generated)
        );
        assert_eq!(SectionHelpers::refresh(&text, &generated), None);
        let edited = text.replace("- Keep it small.", "- Hand-written note.");
        let changed = GeneratedSections {
            invariants: "None.".into(),
            ..generated.clone()
        };
        let refreshed = SectionHelpers::refresh(&edited, &changed).unwrap();
        assert!(
            refreshed.contains("<!-- connor:invariants -->\nNone.\n<!-- /connor:invariants -->")
        );
        assert!(refreshed.contains("- Hand-written note."));
        assert!(!refreshed.contains("Runs once (proved"));
        assert_eq!(
            SectionHelpers::refresh("# A\n\nno markers\n", &changed),
            None
        );
    }
}
