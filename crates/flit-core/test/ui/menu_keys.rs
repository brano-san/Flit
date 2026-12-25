use super::*;

fn read(settings: Json) -> Map<String, Json> {
    let Json::Object(mut map) = settings else { panic!("settings are an object") };
    stabilise(&mut map);
    map
}

#[test]
fn an_old_label_shared_by_two_commands_keeps_its_effect_on_both() {
    assert_eq!(known("", "Отключить", Lang::Ru), ["drive.disconnect", "drive.unmount"]);
    assert_eq!(known("", "Rename", Lang::Ru), ["file.rename"], "another language is asked when the first one has no such label");
    for lang in Lang::ALL {
        for parent in ["", SORT, GROUP, EDIT_TAGS, OPEN_WITH] {
            for (id, label) in labels(parent) {
                let ids = known(parent, label.in_lang(lang), lang);
                assert!(ids.contains(&id) && ids.len() <= 2, "{} in {lang:?} means {ids:?}", label.in_lang(lang));
            }
        }
    }
    let map = read(serde_json::json!({ "general.language": "ru", "menu.hidden_folder": ["Отключить"] }));
    assert_eq!(map["menu.hidden_folder"], serde_json::json!(["@drive.disconnect", "@=Отключить", "@drive.unmount"]));
}

#[test]
fn every_key_has_a_label_to_show_and_an_unknown_one_is_not_shown() {
    for parent in ["", SORT, GROUP, EDIT_TAGS, OPEN_WITH] {
        for (id, _) in labels(parent) {
            let label = label_of(&join(parent, &format!("@{id}"))).map(str::to_owned);
            assert!(label.is_some_and(|l| !l.contains('@') && !l.contains('{')), "{id}");
        }
    }
    for action in super::super::actions::ACTIONS {
        assert!(label_of(&action_key(action.id)).is_some_and(|l| !l.starts_with('@')), "{}", action.id);
    }
    assert_eq!(label_of("@menu.compress › @archive.zip"), Some(S::ActionsArchiveZip.t()));
    assert_eq!(known("", "Create link", Lang::En), known("", "Create shortcut", Lang::En), "a file from the other system");
    assert_eq!(label_of("Send to › Mail"), Some("Mail"));
    assert_eq!(label_of("@tags.edit › @=@work"), Some("@work"));
    assert_eq!(label_of("@future.command"), None);
}

#[test]
fn old_labels_of_every_language_give_the_same_keys_once_and_for_all() {
    let expected = serde_json::json!({
        "menu.pins_file": ["@menu.compress › @archive.zip", "@menu.extract › @archive.extract_folder", "@menu.compress › @archive.7z"],
        "menu.hidden_file": ["@file.rename", "7-Zip › Open", "Dropbox"],
        "menu.order_background": ["@file.paste", "@nav.refresh", "@menu.sort › @details.column.name", "@menu.group › @view.group.name"],
        "menu.hidden_folder": ["@item.pin", "@file.paste"],
        "menu.seen_folder": ["@menu.open_in", "@menu.open_in › @item.open", "@menu.open_in › @item.open_tab", "@item.copy_path"]
    });
    for lang in Lang::ALL {
        for named in [true, false] {
            let t = |s: S| s.in_lang(lang);
            let path = |a: S, b: &str| format!("{}{PATH_SEP}{b}", t(a));
            let with = |s: S, name: &str| i18n::fill(t(s), &[("name", &name)]);
            let mut old = serde_json::json!({
                "menu.pins_file": [path(S::MenuCompress, &with(S::MenuCompressTo, "report.zip")), path(S::MenuExtract, &with(S::MenuExtractTo, "photos")), path(S::MenuCompress, &with(S::MenuCompressTo, "a.7z"))],
                "menu.hidden_file": [t(S::MenuRename), "7-Zip › Open", "Dropbox"],
                "menu.order_background": [t(S::MenuPaste), t(S::MenuRefresh), path(S::MenusSort, t(S::DetailsColumnName)), path(S::MenusGroup, t(S::MenuSortName))],
                "menu.hidden_folder": [t(S::MenuUnpinFromSidebar), t(S::MenuPinToSidebar), t(S::MenuPaste)],
                "menu.seen_folder": [t(S::MenuOpen), t(S::MenuOpenInNewTab), t(S::MenuCopyPath), t(S::MenuCopyAsPath)]
            });
            if named {
                old["general.language"] = lang.code().into();
            }
            let new = read(old);
            for (key, list) in expected.as_object().unwrap() {
                let of_flit: Vec<&Json> = new[key].as_array().unwrap().iter().filter(|k| !k.as_str().unwrap().starts_with(NAMED)).collect();
                assert_eq!(of_flit, list.as_array().unwrap().iter().collect::<Vec<_>>(), "{key} from {lang:?}, language in the file: {named}");
                let (of_shell, hidden) = (new[key].as_array().unwrap().len() - of_flit.len(), key.contains("hidden"));
                assert_eq!(of_shell > 0, hidden, "a hidden label also hides the shell command named like that: {key} from {lang:?}");
            }
            assert_eq!(read(Json::Object(new.clone())), new, "a second reading changes nothing");
        }
    }
}

#[test]
fn keys_and_values_that_are_not_lists_of_names_stay_as_they_are() {
    let odd = serde_json::json!({ "menu.hidden_file": ["Rename", 5], "menu.order_file": "Rename", "menu.hidden_folder": ["@item.open", "@future.command › Rename"], "other": ["Rename"] });
    let mut expected = odd.clone();
    expected["menu.hidden_folder"][1] = "@future.command › @file.rename".into();
    assert_eq!(Json::Object(read(odd)), expected);
}

#[test]
fn an_old_entry_with_the_name_of_an_own_command_stays_with_that_command() {
    let own = |name: S| serde_json::json!({ "name": name.t(), "command": "run {path}" });
    let compress = format!("{}{PATH_SEP}", S::MenuCompress.t());
    let of_other_system = OF_OTHER_SYSTEM[0];
    let copy = format!("@={}", of_other_system.t());
    let old = serde_json::json!({
        "general.language": "en",
        "menu.custom": [own(of_other_system), own(S::ActionsFilePrint), { "name": S::MenuCompress.t(), "items": [own(S::MenuRename)] }, { "name": "@home", "command": "run" }],
        "menu.pins_file": [of_other_system.t(), format!("{compress}{}", S::MenuRename.t()), format!("{compress}{}", S::MenuAddToArchive.t())],
        "menu.hidden_file": [of_other_system.t(), S::ActionsFilePrint.t(), "@file.rename"],
        "menu.order_file": [of_other_system.t(), S::MenuRename.t()],
        "menu.pins_folder": [S::MenuOpenInTerminal.t()]
    });
    let new = read(old);
    assert_eq!(new["menu.pins_file"], serde_json::json!([copy, "@=Compress › Rename", "@menu.compress › @archive.compress"]));
    assert_eq!(new["menu.hidden_file"], serde_json::json!([copy, "@file.print", "@=Print", "@file.rename"]), "Flit shows Print as well, so both stay hidden");
    assert_eq!(new["menu.order_file"], serde_json::json!([copy, "@file.rename"]));
    assert_eq!(new["menu.pins_folder"], serde_json::json!(["@app.terminal", "@=Open in terminal"]), "the shell command that replaces the one of Flit stays pinned");
    assert_eq!(read(Json::Object(new.clone())), new, "a second reading changes nothing");
}
