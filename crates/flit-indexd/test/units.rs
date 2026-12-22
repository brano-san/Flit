fn repo(path: &str) -> String {
    let full = format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{full}: {e}")).replace("\r\n", "\n")
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).collect()
}

const BIN: &str = env!("CARGO_BIN_NAME");

#[test]
fn the_user_unit_starts_this_binary_at_login_with_its_socket() {
    let unit = repo("assets/flit-indexd.service");
    let l = lines(&unit);
    assert!(l.contains(&format!("ExecStart=/usr/bin/{BIN}").as_str()), "{unit}");
    assert!(l.contains(&"WantedBy=default.target") && l.contains(&"Also=flit-indexd.socket"), "{unit}");
    assert!(!unit.contains("@BINDIR@"), "packages install the unit as is");
    let socket = repo("assets/flit-indexd.socket");
    assert!(lines(&socket).contains(&"WantedBy=sockets.target"), "{socket}");
}

#[test]
fn every_linux_package_ships_the_service_binary_and_both_units() {
    let tarball = repo("scripts/package-linux.sh");
    assert!(tarball.contains(&format!("-p {BIN} ")), "the archive build includes the service");
    assert!(tarball.contains(&format!("\"$target/dist/{BIN}\" \"$stage/bin/{BIN}\"")));
    assert!(tarball.contains("\"$root/assets/flit-indexd.service\" \"$root/assets/flit-indexd.socket\" \"$stage/share/flit/systemd/\""));
    let install = repo("scripts/install-linux.sh");
    assert!(install.contains("units=$prefix/share/systemd/user") && install.contains(&format!("\"$prefix/bin/{BIN}\"")));
    let manifest = repo("crates/flit/Cargo.toml");
    for unit in ["flit-indexd.service", "flit-indexd.socket"] {
        assert!(manifest.contains(&format!("[\"../../assets/{unit}\", \"usr/lib/systemd/user/\", \"644\"]")), "deb lacks {unit}");
        assert!(manifest.contains(&format!("dest = \"/usr/lib/systemd/user/{unit}\"")), "rpm lacks {unit}");
        assert!(repo("packaging/aur/PKGBUILD").contains(&format!("assets/{unit} \"$pkgdir/usr/lib/systemd/user/{unit}\"")), "AUR lacks {unit}");
    }
    assert!(manifest.contains(&format!("[\"target/release/{BIN}\", \"usr/bin/\", \"755\"]")));
    assert!(manifest.contains(&format!("dest = \"/usr/bin/{BIN}\"")));
}

#[test]
fn deb_and_rpm_ship_every_icon_size_and_the_file_manager_service_sample() {
    let manifest = repo("crates/flit/Cargo.toml");
    let ships = |source: &str, dir: &str| {
        let name = source.rsplit('/').next().unwrap();
        assert!(manifest.contains(&format!("[\"../../{source}\", \"usr/share/{dir}/\", \"644\"]")), "deb lacks {source}");
        assert!(manifest.contains(&format!("{{ source = \"../../{source}\", dest = \"/usr/share/{dir}/{name}\", mode = \"644\" }}")), "rpm lacks {source}");
    };
    let icons = format!("{}/../../assets/icon/hicolor", env!("CARGO_MANIFEST_DIR"));
    for size in std::fs::read_dir(icons).unwrap() {
        let size = size.unwrap().file_name().into_string().unwrap();
        let file = if size == "scalable" { "flit.svg" } else { "flit.png" };
        ships(&format!("assets/icon/hicolor/{size}/apps/{file}"), &format!("icons/hicolor/{size}/apps"));
    }
    ships("assets/org.freedesktop.FileManager1.service", "flit/dbus");
    assert!(lines(&repo("assets/org.freedesktop.FileManager1.service")).contains(&"Exec=/usr/bin/flit --dbus-activated"));
}

#[test]
fn the_service_hardening_never_needs_user_namespaces() {
    let unit = repo("assets/flit-indexd.service");
    let l = lines(&unit);
    for line in ["NoNewPrivileges=yes", "StateDirectory=flit", "StateDirectoryMode=0700", "Restart=on-failure"] {
        assert!(l.contains(&line), "{line} missing:\n{unit}");
    }
    for key in ["ProtectSystem=", "ProtectHome=", "PrivateTmp=", "PrivateUsers=", "ReadWritePaths=", "ReadOnlyPaths=", "InaccessiblePaths=", "ProtectKernel", "ProtectControlGroups="] {
        assert!(!l.iter().any(|x| x.starts_with(key)), "{key} needs unprivileged user namespaces in a user service and fails with 226/NAMESPACE where they are off:\n{unit}");
    }
}

#[cfg(windows)]
#[test]
fn the_index_service_accepts_absolute_walk_roots_and_rejects_relative_ones() {
    use flit_platform::IndexPlatform;
    use flit_platform_windows::Windows;
    assert!(Windows::walk_source(&[r"C:\some-folder".to_owned()]).is_ok());
    assert!(Windows::walk_source(&["relative".to_owned()]).is_err());
}
