use super::*;
use std::collections::HashSet;
use std::path::Path;

fn sources() -> String {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut all = String::new();
    let mut stack: Vec<_> = ["flit-core", "flit", "flit-platform-windows", "flit-platform", "flit-platform-linux", "flit-platform-linux-gui", "flit-archive", "flit-search"].iter().map(|c| crates.join(c).join("src")).collect();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                all.push_str(&std::fs::read_to_string(&p).unwrap());
                all.push('\n');
            }
        }
    }
    all
}

fn used<'a>(src: &'a str, prefix: &str) -> HashSet<&'a str> {
    src.match_indices(prefix)
        .map(|(at, _)| {
            let rest = &src[at + prefix.len()..];
            &rest[..rest.find(|c| !unicode_ident::is_xid_continue(c)).unwrap_or(rest.len())]
        })
        .collect()
}

#[test]
fn usage_keeps_whole_keys_and_separates_plural_forms() {
    let src = "S::TitleLong.t() S::Title_1, P::Title.pick(1) S::Last";
    assert_eq!(used(src, "S::"), HashSet::from(["TitleLong", "Title_1", "Last"]));
    assert_eq!(used(src, "P::"), HashSet::from(["Title"]));
}

#[test]
fn usage_preserves_unicode_section_names() {
    let src = "S::GroupCaféTitle.t() P::Group東京Count.pick(2) S::GroupCafe\u{301}Title";
    assert_eq!(used(src, "S::"), HashSet::from(["GroupCaféTitle", "GroupCafe\u{301}Title"]));
    assert_eq!(used(src, "P::"), HashSet::from(["Group東京Count"]));
}

#[test]
fn every_key_has_a_translation_and_no_file_has_extra_keys() {
    assert!(MISSING.is_empty(), "missing translations: {MISSING:?}");
    assert!(EXTRA.is_empty(), "keys that English does not have: {EXTRA:?}");
    assert!(MISMATCHED.is_empty(), "plural and plain strings mixed up: {MISMATCHED:?}");
}

#[test]
fn every_key_is_used_in_the_code() {
    let src = sources();
    let singles = used(&src, "S::");
    let plurals = used(&src, "P::");
    let mut unused: Vec<_> = S::ALL.iter().filter(|s| !singles.contains(format!("{s:?}").as_str())).map(|s| s.key()).collect();
    unused.extend(P::ALL.iter().filter(|p| !plurals.contains(format!("{p:?}").as_str())).map(|p| p.key()));
    assert!(unused.is_empty(), "unused keys: {unused:?}");
}

#[test]
fn placeholders_match_in_every_language() {
    let mut mismatches = Vec::new();
    for s in S::ALL {
        let en = placeholders(S_TABLE[Lang::En as usize][s as usize]);
        for l in Lang::ALL {
            let actual = placeholders(S_TABLE[l as usize][s as usize]);
            if actual != en {
                mismatches.push(format!("{}:{} expected {en:?}, found {actual:?}", l.code(), s.key()));
            }
        }
    }
    for p in P::ALL {
        let en = placeholders(P_TABLE[Lang::En as usize][p as usize].last().unwrap_or(&""));
        assert!(en.contains(&"n"), "{} has no {{n}}", p.key());
        for l in Lang::ALL {
            for (i, form) in P_TABLE[l as usize][p as usize].iter().enumerate() {
                let actual = placeholders(form);
                if actual != en {
                    mismatches.push(format!("{}:{} form {} expected {en:?}, found {actual:?}", l.code(), p.key(), i + 1));
                }
            }
        }
    }
    assert!(mismatches.is_empty(), "placeholder mismatches:\n{}", mismatches.join("\n"));
}

#[test]
fn plural_strings_have_the_forms_of_their_language() {
    for p in P::ALL {
        for l in Lang::ALL {
            assert_eq!(P_TABLE[l as usize][p as usize].len(), l.plural_forms(), "{} in {l:?}", p.key());
        }
    }
}

#[test]
fn cldr_plural_rules_for_the_other_languages() {
    let ns = [0u64, 1, 2, 5, 11, 21, 22, 25, 1_000_000, 2_000_000, 1_000_001];
    assert_eq!(ns.map(|n| Lang::Uk.form(n)), ns.map(|n| Lang::Ru.form(n)));
    assert_eq!(ns.map(|n| Lang::De.form(n)), ns.map(|n| Lang::En.form(n)));
    assert_eq!(ns.map(|n| Lang::Fr.form(n)), [0, 0, 2, 2, 2, 2, 2, 2, 1, 1, 2]);
    assert_eq!(ns.map(|n| Lang::Es.form(n)), [2, 0, 2, 2, 2, 2, 2, 2, 1, 1, 2]);
    assert!(ns.iter().all(|&n| Lang::ZhCn.form(n) == 0));
    for l in Lang::ALL {
        assert!(ns.iter().all(|&n| l.form(n) < l.plural_forms()), "{l:?}");
    }
}

#[test]
fn no_string_is_empty_or_padded() {
    for l in Lang::ALL {
        for s in S::ALL {
            let t = S_TABLE[l as usize][s as usize];
            assert!(!t.is_empty() && t.trim() == t, "{} in {l:?}: {t:?}", s.key());
        }
        for p in P::ALL {
            assert!(P_TABLE[l as usize][p as usize].iter().all(|f| !f.is_empty() && f.trim() == *f), "{} in {l:?}", p.key());
        }
    }
}

#[test]
fn russian_plural_rules() {
    let forms: Vec<usize> = [0u64, 1, 2, 4, 5, 11, 12, 14, 15, 21, 22, 25, 101, 111, 112, 1001].iter().map(|&n| Lang::Ru.form(n)).collect();
    assert_eq!(forms, vec![2, 0, 1, 1, 2, 2, 2, 2, 2, 0, 1, 2, 0, 2, 2, 0]);
    assert_eq!([0u64, 1, 2, 21].map(|n| Lang::En.form(n)), [1, 0, 1, 1]);
}

#[test]
fn numbers_follow_the_language() {
    set_lang(Lang::En);
    assert_eq!(num(1234567).to_string(), "1,234,567");
    assert_eq!(num(999).to_string(), "999");
    let mut s = String::new();
    decimal(&mut s, 1.25, 1);
    assert_eq!(s, "1.2");
    set_lang(Lang::Ru);
    assert_eq!(num(1234567).to_string(), "1\u{A0}234\u{A0}567");
    let mut s = String::new();
    decimal(&mut s, 12.5, 1);
    assert_eq!(s, "12,5");
    let cldr = [(Lang::En, "1,000", "12,345"), (Lang::Ru, "1\u{A0}000", "12\u{A0}345"), (Lang::Uk, "1\u{A0}000", "12\u{A0}345"), (Lang::De, "1.000", "12.345"), (Lang::Fr, "1\u{202F}000", "12\u{202F}345"), (Lang::Es, "1000", "12.345"), (Lang::ZhCn, "1,000", "12,345")];
    for (l, four, five) in cldr {
        set_lang(l);
        assert_eq!((num(1000).to_string(), num(12345).to_string()), (four.to_owned(), five.to_owned()), "{l:?}");
    }
    set_lang(Lang::Es);
    assert_eq!(num(1234567).to_string(), "1.234.567");
    set_lang(Lang::En);
}

#[test]
fn fill_replaces_named_placeholders_and_keeps_unknown_ones() {
    assert_eq!(fill("{a} and {b}, {a}", &[("a", &1), ("b", &"x")]), "1 and x, 1");
    assert_eq!(fill("{a} {c}", &[("a", &1)]), "1 {c}");
    assert_eq!(fill("no braces", &[]), "no braces");
}

#[test]
fn language_codes() {
    assert_eq!(Lang::from_code("ru-RU"), Some(Lang::Ru));
    assert_eq!(Lang::from_code("EN"), Some(Lang::En));
    assert_eq!(Lang::from_code("de-DE"), Some(Lang::De));
    assert_eq!(Lang::from_code("fr_CA.UTF-8"), Some(Lang::Fr));
    assert_eq!(Lang::from_code("es"), Some(Lang::Es));
    assert_eq!(Lang::from_code("uk_UA.UTF-8@euro"), Some(Lang::Uk));
    assert_eq!(Lang::from_code("zh-CN"), Some(Lang::ZhCn));
    assert_eq!(Lang::from_code("zh_SG"), Some(Lang::ZhCn));
    assert_eq!(Lang::from_code("zh-TW"), None);
    assert_eq!(Lang::from_code("ja-JP"), None);
    assert_eq!(Lang::from_code("C"), None);
    for l in Lang::ALL {
        assert_eq!(Lang::from_code(l.code()), Some(l));
        assert_eq!(Lang::from_u8(l as u8), l);
    }
}

#[test]
fn language_picker_lists_every_language_in_its_own_name() {
    use crate::ui::settings::{language_of, SETTINGS};
    let Some(crate::ui::settings::Kind::Choice(choices, ..)) = SETTINGS.iter().find(|s| s.id == "general.language").map(|s| s.kind) else { panic!() };
    assert_eq!(choices.len(), Lang::ALL.len() + 1);
    for (k, l) in Lang::ALL.into_iter().enumerate() {
        assert_eq!(choices[k + 1].0, l.code());
        assert_eq!(language_of(k + 1), l);
        let name = choices[k + 1].1;
        assert!(Lang::ALL.iter().all(|&o| name.in_lang(o) == name.en()), "{}", name.key());
    }
}

#[test]
fn pseudo_locale_accentuates_and_expands_ui_text_without_touching_values() {
    set_pseudo(true);
    set_lang(Lang::Ru);
    assert_eq!(lang(), Lang::Pseudo);
    assert_eq!(S::SettingsPageLineTitle.t(), "«Ŝéţţıñĝš ··»");
    assert_eq!(crate::trn!(P::DetailsCountFiles, 1), "«1 ƒıļé ··»");
    assert_eq!(crate::trn!(P::DetailsCountFiles, 3), "«3 ƒıļéš ··»");
    assert!(crate::path::is_label(S::PathHome.t().as_bytes(), S::PathHome));

    let template = "Open {name} in {folder}\nClose {name}";
    let expanded = cache_pseudo(template);
    assert_eq!(placeholders(expanded), ["folder", "name"]);
    let filled = fill(expanded, &[("name", &"Budget 2026.txt"), ("folder", &"C:\\data")]);
    assert_eq!(filled.matches("Budget 2026.txt").count(), 2);
    assert!(filled.contains("C:\\data\n"));
    let phrase = "This is a long label with enough space ".repeat(10);
    let expansion = cache_pseudo(&phrase).chars().count() as f64 / phrase.chars().count() as f64;
    assert!((1.28..1.32).contains(&expansion));
    set_pseudo(false);
}

#[test]
fn pseudo_locale_stays_out_of_settings_logs_and_generated_file_names() {
    use crate::ui::settings::language_of;
    set_lang(Lang::Ru);
    set_pseudo(true);

    assert!(!Lang::ALL.contains(&Lang::Pseudo));
    assert!((0..=Lang::ALL.len()).all(|choice| language_of(choice) != Lang::Pseudo));
    assert_eq!(Lang::from_code("pseudo"), None);
    assert_eq!(S::SettingsPageLineTitle.en(), "Settings");
    assert_eq!(localize(S::ErrorsSearchUnreadableQuery.en()), S::ErrorsSearchUnreadableQuery.t());
    assert_eq!(localize("C:\\data\\Budget.txt"), "C:\\data\\Budget.txt");
    assert_eq!(crate::name::link_name(b"Budget.txt"), crate::name::link_name_in(b"Budget.txt", Lang::En));
    assert_eq!(crate::name::copy_suffix_in(Lang::Pseudo), crate::name::copy_suffix_in(Lang::En));

    set_pseudo(false);
    assert_eq!(lang(), Lang::Ru);
    assert_eq!(S::SettingsPageLineTitle.t(), S::SettingsPageLineTitle.in_lang(Lang::Ru));
}

#[test]
fn every_language_names_this_pc_as_its_unix_term_expects() {
    for l in Lang::ALL.into_iter().filter(|&l| l != Lang::En) {
        assert_ne!(unix_term(S::PathComputer.in_lang(l), l), S::PathComputer.in_lang(l), "{l:?}");
    }
}

#[test]
fn english_errors_are_shown_in_the_chosen_language() {
    set_lang(Lang::Ru);
    for s in S::ALL.into_iter().filter(|s| s.key().starts_with("errors")) {
        let names = placeholders(s.en());
        let sample: Vec<(String, String)> = names.iter().map(|n| (n.to_string(), format!("<{n}7>"))).collect();
        let args: Vec<(&str, &dyn Display)> = sample.iter().map(|(n, v)| (n.as_str(), v as &dyn Display)).collect();
        let en = fill(s.en(), &args);
        assert_eq!(localize(&en), fill(s.in_lang(Lang::Ru), &args), "{}", s.key());
    }
    assert_eq!(localize("C:\\some\\path"), "C:\\some\\path");
    set_lang(Lang::En);
    let any = S::ALL.into_iter().find(|s| s.key().starts_with("errors")).unwrap();
    assert_eq!(localize(any.en()), any.en());
}

#[test]
fn folder_errors_follow_the_language() {
    let e = crate::listing::FsError { kind: crate::listing::FsErrorKind::AccessDenied, code: 5 };
    let coded = |what: &str| if cfg!(windows) { format!("{what} (0x00000005)") } else { what.to_owned() };
    assert_eq!(e.to_string(), coded("Access denied"));
    set_lang(Lang::Ru);
    assert_eq!(e.to_string(), coded("Отказано в доступе"));
    assert_eq!(localize("Access denied (0x00000005)"), "Отказано в доступе (0x00000005)");
    set_lang(Lang::En);
}

#[test]
fn linux_errors_name_their_errno_in_every_language_and_windows_codes_stay() {
    use crate::listing::{FsError, FsErrorKind};
    set_lang(Lang::En);
    let io = FsError { kind: FsErrorKind::Other, code: 5 }.from_linux();
    assert_eq!(io.to_string(), "Error (EIO)");
    assert_eq!(FsError { kind: FsErrorKind::Other, code: 4000 }.from_linux().to_string(), "Error (errno 4000)");
    assert_eq!(FsError { kind: FsErrorKind::AccessDenied, code: 13 }.from_linux().to_string(), "Access denied");
    assert_eq!(FsError { kind: FsErrorKind::Unavailable, code: 0 }.from_linux().to_string(), "Location is not available");
    assert_eq!(FsError { kind: FsErrorKind::Other, code: -1 }.from_linux().to_string(), "Error");
    set_lang(Lang::Ru);
    assert_eq!(io.to_string(), "Ошибка (EIO)");
    set_lang(Lang::En);
    let responding = FsError::not_responding();
    assert_eq!(responding.clone().from_linux(), responding);
    assert_eq!(FsError { kind: FsErrorKind::AccessDenied, code: 5 }.linux_errno(), None);
    let windows = FsError { kind: FsErrorKind::Other, code: 0x8007_0005 };
    assert_eq!(windows.clone().from_linux(), windows);
}

#[test]
fn relocalize_moves_messages_between_languages() {
    set_lang(Lang::En);
    let status = crate::tr!(S::KeymapStatusAssigned, key = "F2", command = S::SidebarDriveLocal.t());
    let plural = crate::trn!(P::DetailsCountFiles, 3);
    let drive = crate::tr_en!(S::SidebarDriveLabel, name = S::SidebarDriveLocal.en(), letter = 'C');
    set_lang(Lang::Ru);
    let ru = relocalize(&status, Lang::En).into_owned();
    assert_eq!(ru, "F2 теперь запускает «Локальный диск»");
    assert_eq!(relocalize(&plural, Lang::En), "3 файла");
    assert_eq!(relocalize(&drive, Lang::En), drive, "a {{name}} that equals a catalogue string is data and stays");
    let local = crate::ui::sidebar::Drive { path: crate::FsPath::parse(r"C:\").unwrap(), label: drive.clone(), total: 0, free: 0, file_system: String::new(), removable: false, unmounted: false, kind: Some(S::SidebarDriveLocal), remote: None };
    assert_eq!(local.title(), "Локальный диск (C:)");
    assert_eq!(crate::ui::sidebar::Drive { kind: None, ..local }.title(), drive);
    let nested = crate::tr_en!(S::UiQuoted, name = S::SidebarDriveLocal.en());
    assert_eq!(relocalize(&nested, Lang::En), crate::tr!(S::UiQuoted, name = S::SidebarDriveLocal.en()));
    assert_eq!(relocalize("Data (D:)", Lang::En), "Data (D:)");
    assert_eq!(relocalize_static(S::ArchiveOk.en(), Lang::En), S::ArchiveOk.in_lang(Lang::Ru));
    assert_eq!(crate::tr!(S::UiQuoted, name = "a"), "«a»");
    assert_eq!(localize(S::ErrorsSearchUnreadableQuery.en()), S::ErrorsSearchUnreadableQuery.in_lang(Lang::Ru));
    set_lang(Lang::En);
    assert_eq!(relocalize(&ru, Lang::Ru), status);
}

#[test]
fn unix_terms_rename_the_trash_and_the_computer() {
    assert_eq!(unix_term(S::PathRecycleBin.en(), Lang::En), "Trash");
    assert_eq!(unix_term("Move {what} to the Recycle Bin", Lang::En), "Move {what} to the Trash");
    assert_eq!(unix_term(S::PathComputer.in_lang(Lang::Ru), Lang::Ru), "Компьютер");
    assert_eq!(unix_term("Файлы нельзя поместить в «Этот компьютер»", Lang::Ru), "Файлы нельзя поместить в «Компьютер»");
    let same = S::MenuCopy.en();
    assert!(std::ptr::eq(unix_term(same, Lang::En), same));
}

#[test]
fn every_language_calls_the_bin_what_linux_desktops_call_it() {
    let trash = [(Lang::En, "Trash"), (Lang::Ru, "Корзина"), (Lang::De, "Papierkorb"), (Lang::Fr, "Corbeille"), (Lang::Es, "Papelera"), (Lang::Uk, "Смітник"), (Lang::ZhCn, "回收站")];
    for (l, name) in trash {
        assert_eq!(unix_term(S::PathRecycleBin.in_lang(l), l), name, "{l:?}");
    }
    let empty: Vec<&str> = [Lang::En, Lang::Es, Lang::Uk].into_iter().map(|l| unix_term(S::UiBinEmpty.in_lang(l), l)).collect();
    assert_eq!(empty, ["Empty Trash", "Vaciar Papelera", "Очистити Смітник"]);
    let windows_only = [(Lang::En, ["Recycle Bin", "This PC"]), (Lang::Es, ["reciclaje", "Este equipo"]), (Lang::Uk, ["ошик", "Цей ПК"])];
    for (l, words) in windows_only {
        for s in S::ALL {
            let text = unix_term(s.in_lang(l), l);
            assert!(words.iter().all(|w| !text.contains(w)), "{l:?} {}: {text}", s.key());
        }
    }
}

#[test]
fn system_choices_name_the_system_not_windows() {
    for l in Lang::ALL {
        for s in [S::SettingsChoiceLanguageSystem, S::SettingsChoiceDateSystem] {
            assert!(!s.in_lang(l).contains("Windows"), "{l:?}");
        }
    }
}

#[test]
fn unix_words_call_shortcuts_links_and_leave_keyboard_shortcuts_alone() {
    assert_eq!(unix_word(S::MenuCreateShortcut), S::MenuCreateLink);
    assert_eq!(unix_word(S::ActionsFilePasteShortcut), S::ActionsFilePasteLink);
    assert_eq!(unix_word(S::A11yButtonAddShortcut), S::A11yButtonAddShortcut);
    for (windows, unix) in UNIX_WORDS {
        assert_eq!(placeholders(windows.en()), placeholders(unix.en()), "{}", unix.key());
        assert!(!unix.en().to_lowercase().contains("shortcut"), "{}", unix.key());
    }
    assert_eq!(S::MenuLink.en(), "Link");
    assert_eq!(S::MenuCreateLink.en(), "Create link");
}

#[test]
fn settings_help_on_linux_names_no_windows_places_or_programs() {
    let helps = [S::SettingsHelpGeneralHomeRecent, S::SettingsHelpGeneralMenuTags, S::SettingsHelpFilesBuiltinArchives, S::SettingsHelpFilesArchivesAsFolders, S::SettingsHelpAdvancedLogLevel, S::SettingsHelpAdvancedDefaultManager, S::SettingsChoiceUnitsBinary];
    for s in helps {
        let linux = unix_word(s);
        assert_ne!(linux, s, "{}", s.key());
        for l in Lang::ALL {
            let text = linux.in_lang(l);
            for windows in ["Windows", "NTFS", "7-Zip", "%LOCALAPPDATA%", "Win+E", "Explorer", "Explorador", "Explorateur", "Проводник", "Провіднику", "资源管理器"] {
                assert!(!text.contains(windows), "{} in {l:?}: {text}", linux.key());
            }
        }
    }
    assert!(S::SettingsHelpAdvancedLogLevel.in_lang(Lang::En).contains("%LOCALAPPDATA%"), "Windows keeps its own help");
    assert_eq!(unix_word(S::SettingsHelpFilesConfirmDelete), S::SettingsHelpFilesConfirmDelete, "help without Windows names stays shared");
}

#[test]
fn linux_elevation_and_read_only_errors_follow_the_language() {
    set_lang(Lang::Ru);
    let retry = crate::tr_en!(S::ErrorsOpsExtraNotElevated, error = "/etc/x: Permission denied", why = crate::tr_en!(S::ErrorsOpsExtraNoPkexec, package = "pkexec"));
    assert_eq!(localize(&retry), "/etc/x: Отказано в доступе. Повторить с правами администратора не удалось: не установлен pkexec. Установите пакет pkexec");
    let at = crate::tr_en!(S::ErrorsOpsExtraReadOnlyWindowsAt, path = "/media/c/a.txt");
    assert!(localize(&at).starts_with("/media/c/a.txt: диск Windows подключён только для чтения"), "{}", localize(&at));
    set_lang(Lang::En);
}

#[test]
fn linux_system_errors_are_shown_in_the_chosen_language() {
    set_lang(Lang::Ru);
    assert_eq!(localize("Permission denied"), "Отказано в доступе");
    assert_eq!(localize("/home/u/a.txt: No space left on device"), "/home/u/a.txt: На устройстве не осталось места", "a path in front of the reason stays as it is");
    assert_eq!(localize("Directory not empty"), S::ErrorsOsNotEmpty.in_lang(Lang::Ru));
    assert_eq!(localize("Permission deniedx"), "Permission deniedx");
    assert_eq!(localize("my file named Permission denied"), "my file named Permission denied", "only a reason after a colon is a system error");
    set_lang(Lang::En);
    assert_eq!(localize("/x: Permission denied"), "/x: Permission denied");
    let mut codes: Vec<i32> = LINUX_ERRNO.iter().map(|e| e.0).collect();
    codes.dedup();
    assert_eq!(codes.len(), LINUX_ERRNO.len(), "every errno is listed once");
    assert_eq!(linux_errno(13), Some(S::ErrorsOsPermissionDenied));
    assert_eq!(linux_errno(2).map(|s| s.en()), Some("No such file or directory"));
    assert_eq!(linux_errno(9999), None);
}

#[cfg(target_os = "linux")]
#[test]
fn errno_texts_match_what_the_system_says() {
    for (code, s) in LINUX_ERRNO {
        let system = crate::fmt::io_reason(&std::io::Error::from_raw_os_error(code));
        assert_eq!(system, s.en(), "{code}");
        let raw = std::io::Error::from_raw_os_error(code).to_string();
        assert!(raw.starts_with(s.en()), "the C library says {raw:?} for {code}");
    }
    assert_eq!(os_error(21), Some(S::ErrorsOsIsADirectory));
    assert_eq!(os_error(1223), None);
    assert_eq!(os_error(0x80070005u32 as i32), None);
    assert_eq!(os_error(crate::listing::NOT_RESPONDING_CODE as i32), None);
}

#[cfg(windows)]
#[test]
fn windows_system_errors_are_shown_in_the_chosen_language() {
    let expected = [
        (2, "No such file or directory"),
        (3, "No such file or directory"),
        (5, "Permission denied"),
        (19, "Read-only file system"),
        (21, "The device is not ready"),
        (32, "Device or resource busy"),
        (33, "Device or resource busy"),
        (39, "No space left on device"),
        (112, "No space left on device"),
        (53, "The network path was not found"),
        (64, "The network resource is no longer available"),
        (67, "The network path was not found"),
        (80, "File exists"),
        (183, "File exists"),
        (145, "Directory not empty"),
        (123, "The file or folder name is invalid"),
        (206, "File name too long"),
        (1223, "The operation was cancelled"),
        (1314, "A required privilege is not held"),
        (740, "Administrator rights are required"),
        (50, "Operation not supported"),
        (1392, "The file or folder is corrupted and unreadable"),
    ];
    let original = lang();
    for l in Lang::ALL {
        set_lang(l);
        for (code, en) in expected {
            let reason = crate::fmt::io_reason(&std::io::Error::from_raw_os_error(code));
            assert_eq!(reason, en, "{code} in {l:?}");
            let key = S::ALL.into_iter().find(|s| s.en() == en).unwrap();
            assert_eq!(localize(&reason), key.in_lang(l), "{code} in {l:?}");
            let path = format!(r"C:\a.txt: {reason}");
            assert_eq!(localize(&path), format!(r"C:\a.txt: {}", key.in_lang(l)), "{code} in {l:?}");
        }
        let denied = crate::fmt::io_reason(&std::io::Error::from_raw_os_error(0x80070005u32 as i32));
        assert_eq!(localize(&denied), S::ErrorsOsPermissionDenied.in_lang(l));
    }
    set_lang(original);
}

#[cfg(windows)]
#[test]
fn windows_system_errors_keep_unknown_codes_and_file_names_intact() {
    let original = lang();
    set_lang(Lang::Ru);
    for code in [0x12345678, 0x80004005u32 as i32, 0x80071234u32 as i32, 0x79, crate::listing::NOT_RESPONDING_CODE as i32] {
        assert_eq!(os_error(code), None, "{code:#x}");
        let e = std::io::Error::from_raw_os_error(code);
        let raw = e.to_string();
        let expected = raw.rsplit_once(" (os error ").map_or(raw.as_str(), |(reason, _)| reason);
        let reason = crate::fmt::io_reason(&e);
        assert_eq!(reason, expected);
        assert_eq!(localize(&reason), reason);
    }
    assert_eq!(crate::FsError::not_responding().to_string(), format!("{} (0x544C0002)", S::ErrorsFsNotResponding.t()));
    for en in ["Permission denied", "The device is not ready", "The operation was cancelled"] {
        let name = format!("my file named {en}");
        assert_eq!(localize(&name), name);
    }
    let reason = crate::fmt::io_reason(&std::io::Error::from_raw_os_error(21));
    assert_ne!(localize(&format!(r"C:\a.txt: {reason}")), format!(r"C:\a.txt: {reason}"));
    assert_eq!(os_error(13), None, "errno numbers mean nothing on Windows");
    set_lang(original);
}

#[test]
fn the_linux_root_terminal_is_described_as_a_root_shell_not_a_command_prompt() {
    let linux = unix_word(S::DescribeAppTerminalAdmin);
    assert_ne!(linux, S::DescribeAppTerminalAdmin);
    for l in Lang::ALL {
        let text = linux.in_lang(l);
        assert!(text.contains("sudo") && text.to_lowercase().contains("root"), "{l:?}: {text}");
        assert!(!text.contains("PowerShell"), "{l:?}: {text}");
    }
    assert!(!S::DescribeAppTerminalAdminLinux.en().to_lowercase().contains("command prompt"));
}

#[test]
fn windows_keeps_its_elevated_command_prompt_description() {
    for l in Lang::ALL {
        assert!(S::DescribeAppTerminalAdmin.in_lang(l).contains("PowerShell"), "{l:?}");
    }
    assert_eq!(unix_word(S::DescribeAppTerminal), S::DescribeAppTerminal, "the ordinary terminal keeps one description");
}

#[test]
fn ukrainian_tab_search_keeps_the_count_before_the_noun() {
    let original = lang();
    set_lang(Lang::Uk);
    for (count, expected) in [(1, "Пошук у 1 вкладці…"), (2, "Пошук у 2 вкладках…"), (5, "Пошук у 5 вкладках…")] {
        assert_eq!(crate::trn!(P::MenusSearchTabs, count), expected);
    }
    set_lang(original);
}

#[test]
fn single_results_and_items_use_the_english_singular() {
    set_lang(Lang::En);
    for (key, expected) in
        [(P::MenusSearchTabs, "Search 1 tab..."), (P::FilterFiles, "Filter 1 item..."), (P::PreviewFilterFiles, "Filter 1 file..."), (P::PreviewFilterLines, "Filter 1 line..."), (P::UiJobItemsSpeed, "1 item/s"), (P::GitSequenceConflicts, "Conflict: 1")]
    {
        assert_eq!(crate::trn!(key, 1), expected);
    }
    assert_eq!(crate::trn!(P::DiskChangesCount, 1, shown = 1), "Showing 1 of 1 loaded entry. CSV includes all loaded entries.");
}

#[test]
fn the_russian_catalog_names_quick_access_in_russian_and_spells_yo() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/ru");
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for wrong in ["Quick Access", "удается", "удаленны", "закрепленны", "Закрепленны", " еще ", "\"Еще ", "отключен "] {
            assert!(!text.contains(wrong), "{wrong:?} in {}", path.display());
        }
    }
}
