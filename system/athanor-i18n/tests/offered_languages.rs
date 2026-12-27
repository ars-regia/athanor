//! The list of languages the Language page offers (doc_languages.md LN4, LN16), from a fixture
//! `locale -a` output and a fixture `LINGUAS`.

use athanor_i18n::{offered_from, parse_linguas};

const LOCALES: &str =
    "C\nC.utf8\nPOSIX\nde_DE.utf8\nen_US.utf8\nit_IT.utf8\nit_IT\nfr_FR.iso88591\nfr_FR.utf8\n";

#[test]
fn complete_languages_come_first_and_the_rest_are_partial() {
    let shipped = parse_linguas("# the shipped languages\nen\nit\n\n");
    assert_eq!(shipped, ["en", "it"]);
    let offered = offered_from(LOCALES, &shipped);
    let names: Vec<_> = offered
        .iter()
        .map(|o| (o.locale.as_str(), o.complete))
        .collect();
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

#[test]
fn a_full_code_lists_its_territory_alone_and_a_language_all_of_its_territories() {
    let locales = "pt_BR.utf8\npt_PT.utf8\nen_US.utf8\nen_GB.utf8\nzh_CN.utf8\nzh_TW.utf8\n";
    let shipped = parse_linguas("pt_BR\nen\nzh_CN\n");
    let names: Vec<_> = offered_from(locales, &shipped)
        .into_iter()
        .map(|o| (o.locale, o.complete))
        .collect();
    assert_eq!(
        names,
        [
            ("en_GB.utf8".to_owned(), true),
            ("en_US.utf8".to_owned(), true),
            ("pt_BR.utf8".to_owned(), true),
            ("zh_CN.utf8".to_owned(), true),
            ("pt_PT.utf8".to_owned(), false),
            ("zh_TW.utf8".to_owned(), false),
        ]
    );
}

#[test]
fn a_missing_linguas_degrades_to_every_language_partial() {
    // The test image has no /usr/share/athanor/i18n/LINGUAS: the list is still offered.
    if std::path::Path::new(athanor_i18n::SHIPPED_LANGUAGES_FILE).exists() {
        return;
    }
    let languages = athanor_i18n::offered_languages().expect("locale -a runs");
    assert!(languages.linguas.is_none(), "an absent LINGUAS is no error");
    assert!(languages.offered.iter().all(|o| !o.complete));
}
