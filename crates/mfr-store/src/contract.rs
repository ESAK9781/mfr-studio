//! Store contract: one behavioral test suite run against every backend (SQLite on native,
//! the key-value store used by the web build), so desktop and browser behave identically.

macro_rules! store_contract_tests {
    ($store:ty, $open:expr) => {
        #[allow(unused_imports)]
        use crate::*;
        use chrono::Duration;
        use mfr_core::{Branch, DateFormat, LetterheadMode, MfrDocument, Paragraph, PersonRecord, Rank};
        use std::path::PathBuf;
        use uuid::Uuid;

        fn open() -> $store {
            $open
        }

            fn person(first: &str, last: &str, office: &str) -> PersonRecord {
                PersonRecord {
                    id: Uuid::new_v4(),
                    first_name: first.into(),
                    middle_initial: None,
                    last_name: last.into(),
                    suffix: None,
                    rank: Rank::Capt,
                    custom_rank: None,
                    branch: Branch::USAF,
                    credentials: None,
                    duty_title: "Flight Commander".into(),
                    org_symbol: office.into(),
                    org_name: None,
                    street_address: None,
                    city_state_zip: None,
                    dsn_phone: None,
                    comm_phone: None,
                    email: None,
                    is_default_author: false,
                    use_count: 0,
                    last_used_at: None,
                }
            }

            fn doc(subject: &str, body: &str) -> MfrDocument {
                let mut d = MfrDocument::new_mfr(subject);
                d.paragraphs = vec![Paragraph::new(0, body)];
                d
            }


            #[test]
            fn roundtrip_document_and_personnel() {
                let store = open();
                let d = MfrDocument::new_mfr("Personnel Cache Test");
                store.save_document(&d).unwrap();
                let docs = store.list_documents().unwrap();
                assert_eq!(docs.len(), 1);
                assert_eq!(docs[0].subject, "Personnel Cache Test");
                assert_eq!(store.get_document(d.id).unwrap().unwrap().id, d.id);

                let mut p = person("Bestin", "Blue", "ACSC/CCS");
                p.middle_initial = Some("D".into());
                p.is_default_author = true;
                p.use_count = 5;
                store.upsert_person(&p).unwrap();
                let found = store.search_personnel("blue").unwrap();
                assert_eq!(found.len(), 1);
                assert_eq!(found[0], p);
                assert_eq!(store.get_person(p.id).unwrap().unwrap(), p);
            }

            #[test]
            fn fts_searches_subject_body_recipients_and_tags() {
                let store = open();
                let mut a = doc("Fuel Policy Waiver", "Refueling operations are suspended.");
                a.memorandum_for = vec!["37 TRW/CC".into()];
                a.tags = vec!["logistics".into()];
                let b = doc("Meeting Notes", "Attendees discussed squadron readiness.");
                store.save_document(&a).unwrap();
                store.save_document(&b).unwrap();

                let ids = |q: &str| -> Vec<Uuid> {
                    store.search_documents(q).unwrap().into_iter().map(|d| d.id).collect()
                };
                assert_eq!(ids("waiver"), vec![a.id]); // subject
                assert_eq!(ids("refueling"), vec![a.id]); // body
                assert_eq!(ids("trw"), vec![a.id]); // memorandum_for
                assert_eq!(ids("logistics"), vec![a.id]); // tags
                assert_eq!(ids("readiness"), vec![b.id]);
                assert_eq!(ids("refuel"), vec![a.id]); // prefix
                assert_eq!(ids("fuel waiver"), vec![a.id]); // AND semantics
                assert!(ids("fuel readiness").is_empty());
                assert!(ids("nonexistent").is_empty());
            }

            #[test]
            fn fts_input_is_never_parsed_as_query_syntax() {
                let store = open();
                store.save_document(&doc("AND OR NOT Test", "body")).unwrap();
                for q in ["\"", "*", "NEAR(", "a OR", "subject:", "-", "\"unterminated", "((", "!!!"] {
                    store.search_documents(q).unwrap();
                }
                assert_eq!(store.search_documents("and or not").unwrap().len(), 1);
            }

            #[test]
            fn fts_blank_query_lists_everything() {
                let store = open();
                store.save_document(&doc("One", "x")).unwrap();
                store.save_document(&doc("Two", "y")).unwrap();
                assert_eq!(store.search_documents("   ").unwrap().len(), 2);
            }

            #[test]
            fn fts_tracks_updates_and_deletes() {
                let store = open();
                let mut d = doc("Original Subject", "alpha");
                store.save_document(&d).unwrap();
                assert_eq!(store.search_documents("alpha").unwrap().len(), 1);

                d.paragraphs = vec![Paragraph::new(0, "bravo")];
                store.save_document(&d).unwrap();
                assert!(store.search_documents("alpha").unwrap().is_empty());
                assert_eq!(store.search_documents("bravo").unwrap().len(), 1);
                assert_eq!(store.list_documents().unwrap().len(), 1);

                store.delete_document(d.id).unwrap();
                assert!(store.search_documents("bravo").unwrap().is_empty());
            }

            #[test]
            fn fts_ranks_subject_hits_above_body_hits() {
                let store = open();
                let body_hit = doc("Unrelated Title", "This mentions deployment once.");
                let subject_hit = doc("Deployment Checklist", "Nothing else here.");
                store.save_document(&body_hit).unwrap();
                store.save_document(&subject_hit).unwrap();
                let found = store.search_documents("deployment").unwrap();
                assert_eq!(found[0].id, subject_hit.id);
                assert_eq!(found[1].id, body_hit.id);
            }

            #[test]
            fn personnel_crud_and_multi_token_search() {
                let store = open();
                let mut p = person("Margarette", "Lewis", "20 FW/CC");
                store.upsert_person(&p).unwrap();
                store.upsert_person(&person("Jane", "Smith", "20 FW/DO")).unwrap();

                assert_eq!(store.list_personnel().unwrap().len(), 2);
                assert_eq!(store.search_personnel("20 fw").unwrap().len(), 2);
                assert_eq!(store.search_personnel("lewis cc").unwrap().len(), 1);
                assert_eq!(store.search_personnel("capt smith").unwrap().len(), 1);
                assert!(store.search_personnel("lewis do").unwrap().is_empty());
                // LIKE wildcards are literals.
                assert!(store.search_personnel("%").unwrap().is_empty());
                assert!(store.search_personnel("_").unwrap().is_empty());

                p.duty_title = "Commander".into();
                store.upsert_person(&p).unwrap();
                assert_eq!(store.get_person(p.id).unwrap().unwrap().duty_title, "Commander");
                assert_eq!(store.list_personnel().unwrap().len(), 2);

                assert!(store.delete_person(p.id).unwrap());
                assert!(!store.delete_person(p.id).unwrap());
                assert!(store.get_person(p.id).unwrap().is_none());
            }

            #[test]
            fn frecency_orders_by_use_count_and_recency() {
                let store = open();
                let now = Utc::now();
                let never = person("Never", "Used", "1 AA/CC");
                let heavy_old = person("Heavy", "Old", "2 BB/CC");
                let light_recent = person("Light", "Recent", "3 CC/CC");
                let heavy_recent = person("Heavy", "Recent", "4 DD/CC");
                for p in [&never, &heavy_old, &light_recent, &heavy_recent] {
                    store.upsert_person(p).unwrap();
                }
                // 10 uses a year ago = 10*10 = 100; 2 uses today = 2*100 = 200; 10 uses today = 1000.
                for _ in 0..10 {
                    store.record_person_use_at(heavy_old.id, now - Duration::days(365)).unwrap();
                    store.record_person_use_at(heavy_recent.id, now).unwrap();
                }
                for _ in 0..2 {
                    store.record_person_use_at(light_recent.id, now).unwrap();
                }

                let order: Vec<Uuid> = store
                    .search_personnel_at("", now)
                    .unwrap()
                    .into_iter()
                    .map(|p| p.id)
                    .collect();
                assert_eq!(order, vec![heavy_recent.id, light_recent.id, heavy_old.id, never.id]);

                let stored = store.get_person(heavy_recent.id).unwrap().unwrap();
                assert_eq!(stored.use_count, 10);
                assert!(stored.last_used_at.is_some());

                // Ranking is recomputed against "now": 400 days later every score has decayed to
                // the oldest bucket, so use count dominates (10 uses > 2 uses > never used).
                let later = now + Duration::days(400);
                let aged = store.search_personnel_at("", later).unwrap();
                assert_eq!(aged[2].id, light_recent.id);
                assert_eq!(aged[3].id, never.id);
            }

            #[test]
            fn frecency_score_buckets() {
                let now = Utc::now();
                assert_eq!(frecency_score(5, None, now), 0.0);
                assert_eq!(frecency_score(2, Some(now), now), 200.0);
                assert_eq!(frecency_score(2, Some(now - Duration::days(10)), now), 140.0);
                assert_eq!(frecency_score(2, Some(now - Duration::days(20)), now), 100.0);
                assert_eq!(frecency_score(2, Some(now - Duration::days(60)), now), 60.0);
                assert_eq!(frecency_score(2, Some(now - Duration::days(400)), now), 20.0);
            }

            #[test]
            fn record_use_unknown_person_is_not_found() {
                let store = open();
                assert!(matches!(
                    store.record_person_use(Uuid::new_v4()),
                    Err(StoreError::NotFound(_))
                ));
            }

            #[test]
            fn record_use_increments_count_and_sets_timestamp() {
                let store = open();
                let p = person("A", "B", "1 XX/CC");
                store.upsert_person(&p).unwrap();
                store.record_person_use(p.id).unwrap();
                store.record_person_use(p.id).unwrap();
                let got = store.get_person(p.id).unwrap().unwrap();
                assert_eq!(got.use_count, 2);
                assert!(got.last_used_at.is_some());
            }

            #[test]
            fn set_default_author_is_exclusive_and_atomic() {
                let store = open();
                let a = person("Alpha", "One", "1 AA/CC");
                let b = person("Bravo", "Two", "2 BB/CC");
                store.upsert_person(&a).unwrap();
                store.upsert_person(&b).unwrap();
                assert!(store.get_default_author().unwrap().is_none());

                store.set_default_author(a.id).unwrap();
                assert_eq!(store.get_default_author().unwrap().unwrap().id, a.id);
                store.set_default_author(b.id).unwrap();
                assert_eq!(store.get_default_author().unwrap().unwrap().id, b.id);
                assert!(!store.get_person(a.id).unwrap().unwrap().is_default_author);

                // Unknown id: error, and the existing default is NOT cleared (rolled back).
                assert!(matches!(
                    store.set_default_author(Uuid::new_v4()),
                    Err(StoreError::NotFound(_))
                ));
                assert_eq!(store.get_default_author().unwrap().unwrap().id, b.id);

                // Re-setting the current default is a no-op success.
                store.set_default_author(b.id).unwrap();
                let count = store
                    .list_personnel()
                    .unwrap()
                    .into_iter()
                    .filter(|p| p.is_default_author)
                    .count();
                assert_eq!(count, 1);
            }

            #[test]
            fn upserting_a_default_person_demotes_the_previous_default() {
                let store = open();
                let mut a = person("Alpha", "One", "1 AA/CC");
                a.is_default_author = true;
                let mut b = person("Bravo", "Two", "2 BB/CC");
                b.is_default_author = true;
                store.upsert_person(&a).unwrap();
                store.upsert_person(&b).unwrap();
                assert_eq!(store.get_default_author().unwrap().unwrap().id, b.id);
                assert!(!store.get_person(a.id).unwrap().unwrap().is_default_author);
            }

            #[test]
            fn default_author_listed_first() {
                let store = open();
                let a = person("Alpha", "One", "1 AA/CC");
                let b = person("Bravo", "Two", "2 BB/CC");
                store.upsert_person(&a).unwrap();
                store.upsert_person(&b).unwrap();
                for _ in 0..5 {
                    store.record_person_use(a.id).unwrap();
                }
                store.set_default_author(b.id).unwrap();
                assert_eq!(store.list_personnel().unwrap()[0].id, b.id);
            }

            #[test]
            fn personnel_json_export_import_roundtrip_is_idempotent() {
                let src = open();
                let mut a = person("Alpha", "Zulu", "1 AA/CC");
                a.is_default_author = true;
                a.email = Some("alpha.zulu@us.af.mil".into());
                let b = person("Bravo", "Alpha", "2 BB/CC");
                src.upsert_person(&a).unwrap();
                src.upsert_person(&b).unwrap();
                src.record_person_use(b.id).unwrap();

                let json = src.export_personnel_json().unwrap();
                let parsed: Vec<PersonRecord> = serde_json::from_str(&json).unwrap();
                assert_eq!(parsed.len(), 2);
                assert_eq!(parsed[0].last_name, "Alpha"); // sorted by last name

                let dst = open();
                assert_eq!(dst.import_personnel_json(&json).unwrap(), 2);
                assert_eq!(dst.import_personnel_json(&json).unwrap(), 2); // idempotent
                assert_eq!(dst.list_personnel().unwrap().len(), 2);
                assert_eq!(dst.get_person(a.id).unwrap().unwrap(), a);
                assert_eq!(dst.get_default_author().unwrap().unwrap().id, a.id);
                assert_eq!(dst.get_person(b.id).unwrap().unwrap().use_count, 1);
                assert_eq!(dst.export_personnel_json().unwrap(), json);
            }

            #[test]
            fn import_keeps_local_default_author() {
                let store = open();
                let mine = person("Me", "Local", "1 AA/CC");
                store.upsert_person(&mine).unwrap();
                store.set_default_author(mine.id).unwrap();

                let mut theirs = person("Their", "Remote", "9 ZZ/CC");
                theirs.is_default_author = true;
                let json = serde_json::to_string(&vec![theirs.clone()]).unwrap();
                store.import_personnel_json(&json).unwrap();

                assert_eq!(store.get_default_author().unwrap().unwrap().id, mine.id);
                assert!(!store.get_person(theirs.id).unwrap().unwrap().is_default_author);
            }

            #[test]
            fn import_adopts_default_when_none_exists_and_collapses_duplicates() {
                let store = open();
                let mut a = person("Alpha", "One", "1 AA/CC");
                a.is_default_author = true;
                let mut b = person("Bravo", "Two", "2 BB/CC");
                b.is_default_author = true;
                let json = serde_json::to_string(&vec![a.clone(), b]).unwrap();
                store.import_personnel_json(&json).unwrap();
                assert_eq!(store.get_default_author().unwrap().unwrap().id, a.id);
            }

            #[test]
            fn invalid_import_changes_nothing() {
                let store = open();
                store.upsert_person(&person("Keep", "Me", "1 AA/CC")).unwrap();
                assert!(matches!(
                    store.import_personnel_json("{not json"),
                    Err(StoreError::Serde(_))
                ));
                assert!(matches!(
                    store.import_personnel_json(r#"[{"id": "nope"}]"#),
                    Err(StoreError::Serde(_))
                ));
                assert_eq!(store.list_personnel().unwrap().len(), 1);
            }

            #[test]
            fn custom_template_roundtrip() {
                let store = open();
                let mut d = doc("{{AUTHOR_ORG}} Weekly Sync", "Held on {{TODAY}}.");
                d.tags = vec!["weekly".into()];
                let saved = store
                    .save_custom_template("Weekly Sync", "Recurring meeting MFR", &d)
                    .unwrap();
                assert_eq!(saved.name, "Weekly Sync");
                assert_eq!(saved.document, d);

                let listed = store.list_custom_templates().unwrap();
                assert_eq!(listed, vec![saved.clone()]);

                let fresh = listed[0].instantiate();
                assert_ne!(fresh.id, d.id);
                assert_eq!(fresh.subject, d.subject);
                assert_eq!(fresh.paragraphs, d.paragraphs);

                assert!(store.delete_custom_template(saved.id).unwrap());
                assert!(!store.delete_custom_template(saved.id).unwrap());
                assert!(store.list_custom_templates().unwrap().is_empty());
            }

            #[test]
            fn saving_template_with_same_name_replaces_in_place() {
                let store = open();
                let first = store
                    .save_custom_template("Policy", "v1", &doc("Policy v1", "a"))
                    .unwrap();
                let second = store
                    .save_custom_template("  policy ", "v2", &doc("Policy v2", "b"))
                    .unwrap();
                assert_eq!(first.id, second.id);
                assert_eq!(second.description, "v2");
                assert_eq!(second.document.subject, "Policy v2");
                assert_eq!(second.created_at, first.created_at);
                assert_eq!(store.list_custom_templates().unwrap().len(), 1);
            }

            #[test]
            fn custom_templates_listed_by_name_and_not_in_library() {
                let store = open();
                store.save_custom_template("Zeta", "", &doc("z", "z")).unwrap();
                store.save_custom_template("Alpha", "", &doc("a", "a")).unwrap();
                let names: Vec<String> = store
                    .list_custom_templates()
                    .unwrap()
                    .into_iter()
                    .map(|t| t.name)
                    .collect();
                assert_eq!(names, vec!["Alpha", "Zeta"]);
                assert!(store.list_documents().unwrap().is_empty());
                assert!(store.search_documents("zeta").unwrap().is_empty());
            }

            #[test]
            fn autosave_recovery_roundtrip() {
                let store = open();
                assert!(store.load_latest_autosave().unwrap().is_none());

                let mut d = doc("Crash Test", "first draft");
                store.save_autosave(&d).unwrap();
                d.paragraphs = vec![Paragraph::new(0, "second draft")];
                store.save_autosave(&d).unwrap();

                let recovered = store.load_latest_autosave().unwrap().unwrap();
                assert_eq!(recovered, d);

                // Autosave never pollutes the library or the search index.
                assert!(store.list_documents().unwrap().is_empty());
                assert!(store.search_documents("draft").unwrap().is_empty());

                store.clear_autosave(d.id).unwrap();
                assert!(store.load_latest_autosave().unwrap().is_none());
            }

            #[test]
            fn latest_autosave_is_most_recently_saved_document() {
                let store = open();
                let a = doc("A", "a");
                let b = doc("B", "b");
                store.save_autosave(&a).unwrap();
                store.save_autosave(&b).unwrap();
                assert_eq!(store.load_latest_autosave().unwrap().unwrap().id, b.id);
                store.save_autosave(&a).unwrap(); // re-saving A makes it the latest again
                assert_eq!(store.load_latest_autosave().unwrap().unwrap().id, a.id);
                store.clear_autosave(a.id).unwrap();
                assert_eq!(store.load_latest_autosave().unwrap().unwrap().id, b.id);
            }

            #[test]
            fn deleting_a_document_discards_its_autosave() {
                let store = open();
                let d = doc("Gone", "x");
                store.save_document(&d).unwrap();
                store.save_autosave(&d).unwrap();
                store.delete_document(d.id).unwrap();
                assert!(store.load_latest_autosave().unwrap().is_none());
            }

            #[test]
            fn app_settings_defaults_and_persistence_roundtrip() {
                let store = open();
                let initial = store.get_app_settings().unwrap();
                assert_eq!(initial, AppSettings::default());
                assert!(initial.dark_mode);
                assert_eq!(initial.letterhead_mode, LetterheadMode::ComputerGenerated);
                assert_eq!(initial.date_format, DateFormat::MilitaryLong);

                let custom = AppSettings {
                    letterhead_mode: LetterheadMode::PrePrintedReserve,
                    department_line: "DEPARTMENT OF THE SPACE FORCE".into(),
                    organization_line: "SPACE DELTA 4".into(),
                    show_seal: false,
                    default_custom_seal_path: Some("/data/seals/daf.png".into()),
                    default_unit_seal_path: Some("/data/seals/unit.png".into()),
                    date_format: DateFormat::MilitaryShort,
                    auto_margins: false,
                    auto_fit_font: false,
                    show_page_numbers_on_two_page: true,
                    dark_mode: false,
                    setup_status: SetupStatus::Completed,
                    auto_update: false,
                };
                assert_eq!(initial.setup_status, SetupStatus::NotStarted);
                store.save_app_settings(&custom).unwrap();
                let loaded = store.get_app_settings().unwrap();
                assert_eq!(loaded, custom);

                // Apply settings to a fresh document.
                let mut d = MfrDocument::new_mfr("Settings Applied");
                loaded.apply_to_document(&mut d);
                assert_eq!(d.letterhead.mode, LetterheadMode::PrePrintedReserve);
                assert_eq!(d.letterhead.department_line, "DEPARTMENT OF THE SPACE FORCE");
                assert_eq!(d.letterhead.organization_line, "SPACE DELTA 4");
                assert!(!d.letterhead.show_seal);
                assert_eq!(d.letterhead.custom_seal_path.as_deref(), Some("/data/seals/daf.png"));
                assert_eq!(d.letterhead.unit_seal_path.as_deref(), Some("/data/seals/unit.png"));
                assert_eq!(d.date_format, DateFormat::MilitaryShort);
                assert!(!d.auto_margins);
                assert!(!d.auto_fit_font);
                assert!(d.show_page_numbers_on_two_page);
            }

            #[test]
            fn app_settings_without_custom_seal_key_still_load() {
                // Settings JSON persisted before custom seals existed.
                let old = r#"{"show_seal":true,"dark_mode":false}"#;
                let s: AppSettings = serde_json::from_str(old).unwrap();
                assert_eq!(s.default_custom_seal_path, None);
                assert_eq!(s.default_unit_seal_path, None);
                assert!(!serde_json::to_string(&s).unwrap().contains("seal_path"));
                let mut d = MfrDocument::new_mfr("No custom seal");
                s.apply_to_document(&mut d);
                assert_eq!(d.letterhead.custom_seal_path, None);
                assert_eq!(d.letterhead.unit_seal_path, None);
            }

            #[test]
            fn document_file_path_tracking_and_preservation_on_resave() {
                let store = open();
                let mut d = doc("File Path Test", "Body text");
                store.save_document(&d).unwrap();
                assert_eq!(store.get_document_file_path(d.id).unwrap(), None);
                assert!(store.list_document_file_paths().unwrap().is_empty());

                let path = PathBuf::from("/tmp/example-policy.mfr");
                store.set_document_file_path(d.id, Some(&path)).unwrap();
                assert_eq!(store.get_document_file_path(d.id).unwrap(), Some(path.clone()));
                assert_eq!(
                    store.list_document_file_paths().unwrap().get(&d.id),
                    Some(&path)
                );
                assert_eq!(
                    store.find_document_by_file_path(&path).unwrap().map(|x| x.id),
                    Some(d.id)
                );

                // Re-saving the document via save_document must preserve its bound file_path.
                d.subject = "Updated Subject".into();
                store.save_document(&d).unwrap();
                assert_eq!(store.get_document_file_path(d.id).unwrap(), Some(path.clone()));

                // Clearing file_path works cleanly.
                store.set_document_file_path(d.id, None).unwrap();
                assert_eq!(store.get_document_file_path(d.id).unwrap(), None);
                assert!(store.list_document_file_paths().unwrap().is_empty());
            }
    };
}
