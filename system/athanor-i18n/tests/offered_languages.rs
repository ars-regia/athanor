//! The list of languages the Language page offers (doc_languages.md LN4, LN16), from a fixture
//! `locale -a` output and a fixture `LINGUAS`.

use athanor_i18n::{offered_from, parse_linguas};

const LOCALES: &str = "C\nC.utf8\nPOSIX\nde_DE.utf8\nen_US.utf8\nit_IT.utf8\nit_IT\nfr_FR.iso88591\nfr_FR.utf8\n";

#[test]
fn complete_languages_come_first_and_the_rest_are_partial() {
    let shipped = parse_linguas("# the shipped languages\nen\nit\n\n");
    assert_eq!(shipped, ["en", "it"]);
    let offered = offered_from(LOCALES, &shipped);
    let names: Vec<_> = offered.iter().map(|o| (o.locale.as_str(), o.complete)).collect();
    assert_eq!(
        names,
        [
            ("en_US.utf8", true),
            ("it_IT.utf8", true),
            ("de_DE.utf8", false),
            ("fr_FR.utf8", false),
        ]
    );
}

#[test]
fn nothing_shipped_marks_nothing_complete() {
    assert!(offered_from(LOCALES, &[]).iter().all(|o| !o.complete));
}
