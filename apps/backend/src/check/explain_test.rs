//! Tests of the explanation pages (a `_test` file: not counted as owned code by C0014).

use super::*;

#[test]
fn every_code_has_a_page_that_names_it() {
    for code in Code::ALL {
        let page = code.explain();
        assert!(
            page.starts_with(&format!("{code}: ")),
            "{code} page must start with its code"
        );
        assert!(page.contains("Example"), "{code} page needs an example");
        assert!(page.contains("Fix:"), "{code} page needs a fix");
        let stage = code.stage();
        assert!(
            page.contains(&format!(
                "Stage: {} of 4 ({})",
                stage.number(),
                stage.name()
            )),
            "{code} page must name its stage"
        );
    }
}

#[test]
fn fixable_codes_name_the_fix_flag() {
    for code in Code::ALL {
        let page = code.explain();
        match code {
            Code::C0001 | Code::C0005 | Code::C0007 | Code::C0026 => {
                assert!(page.contains("`connor check --fix` can fix this"), "{code}");
            }
            Code::C0004 => {
                assert!(page.contains("`connor check --fix --fix-uses` can fix this"));
            }
            _ => assert!(!page.contains("can fix this"), "{code}"),
        }
    }
}

#[test]
fn c0006_lists_every_allowable_code_and_no_other() {
    let page = Code::C0006.explain();
    let line = page
        .lines()
        .skip_while(|l| !l.contains("only these codes can be suppressed"))
        .nth(1)
        .unwrap();
    for code in Code::ALL {
        assert_eq!(
            line.contains(&code.to_string()),
            code.allowable(),
            "{code} in the C0006 list: {line}"
        );
    }
    let last = Code::ALL[Code::ALL.len() - 1];
    assert!(page.contains(&format!("(C0001 to {last})")), "{page}");
    assert!(!page.contains('{'), "unfilled placeholder: {page}");
}

#[test]
fn suppress_section_matches_allowable() {
    for code in Code::ALL {
        let page = code.explain();
        if code.allowable() {
            assert!(
                page.contains(&format!("allow {code} ")),
                "{code} page must show its `allow` line"
            );
        } else {
            assert!(
                page.contains(&format!("you cannot suppress {code}")),
                "{code} page must say it cannot be suppressed"
            );
        }
    }
}
