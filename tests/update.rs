//! The updater: what counts as a new version, what may be downloaded, and that only the real file is accepted.
use kasi::update::*;

#[test]
fn versions() {
    assert_eq!(version("v0.6.0"), Some((0, 6, 0)));
    assert_eq!(version("0.6"), Some((0, 6, 0)));
    assert!(version("v0.10.0") > version("v0.9.9"));
    for bad in ["", "v", "6", "v0.6-test", "0.6.0.1", "../0.6", "v0..6", "v0.6.99999999", "latest"] {
        assert_eq!(version(bad), None, "{bad}");
    }
    assert_eq!((short((0, 6, 0)), short((0, 5, 1))), ("0.6".into(), "0.5.1".into()));
    assert!(version(NOW).is_some());
}
fn release(name: &str, url: &str, digest: &str) -> Vec<u8> {
    serde_json::json!({"tag_name": "v9.1.0", "draft": false, "prerelease": false, "body": "## New\r\n\r\n- **Faster:** very\r\n- Plain `code` line.\r\n- **Three**\r\n- **Four**\r\n",
        "assets": [{"name": "notes.txt", "size": 3, "browser_download_url": "x"}, {"name": name, "size": 10, "state": "uploaded", "digest": digest, "browser_download_url": url}]}).to_string().into_bytes()
}
#[test]
fn only_kasis_own_installer_is_offered() {
    let sha = format!("sha256:{}", "a".repeat(64));
    let ok = "https://github.com/Shamu620/kasi/releases/download/v9.1.0/Kasi-Setup.exe";
    let r = parse(&release("Kasi-Setup.exe", ok, &sha)).unwrap();
    assert_eq!((r.version, r.size, r.url.as_str()), ((9, 1, 0), 10, ok));
    assert_eq!(r.news, ["Faster", "Plain code line", "Three"]);
    assert!(parse(&release("Kasi-Setup_v_9.1.0.exe", ok, &sha)).is_some());
    for (name, url, digest) in [
        ("Kasi-Setup.exe", "https://github.com/someone/kasi/releases/download/v9/Kasi-Setup.exe", sha.as_str()),
        ("Kasi-Setup.exe", "http://github.com/Shamu620/kasi/releases/download/v9/Kasi-Setup.exe", &sha),
        ("Kasi-Setup.exe", "https://github.com/Shamu620/kasi/releases/download/../../../evil/x.exe", &sha),
        ("Kasi-Setup.exe", "https://github.com/Shamu620/kasi/releases/download/a b", &sha),
        ("Other.exe", ok, &sha),
        ("Kasi-Setup.exe", ok, ""),
        ("Kasi-Setup.exe", ok, "sha256:123"),
        ("Kasi-Setup.exe", ok, "md5:aaaa"),
    ] {
        assert!(parse(&release(name, url, digest)).is_none(), "{name} {url} {digest}");
    }
    for junk in ["", "{}", "[]", "null", "{\"tag_name\":5}", "{\"tag_name\":\"v9.0.0\",\"assets\":7}", "<html>"] {
        assert!(parse(junk.as_bytes()).is_none());
    }
}
#[test]
fn fingerprints() {
    let h = |b: &[u8]| sha256(b).unwrap();
    assert_eq!(h(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(h(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(h(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    assert_eq!(h(&vec![b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    // A reader that hands out odd pieces gives the same answer.
    struct Bits<'a>(&'a [u8], usize);
    impl std::io::Read for Bits<'_> {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.1 = self.1 * 7 % 131 + 1;
            let n = self.1.min(b.len()).min(self.0.len());
            b[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let data: Vec<u8> = (0..200_003u32).map(|x| (x * 31 % 251) as u8).collect();
    assert_eq!(sha256(Bits(&data, 3)).unwrap(), h(&data));
}
/// The real thing: ask GitHub, download Kasi's newest installer and check it. Only where the internet can be used.
#[test]
fn the_newest_release_can_be_fetched() {
    if std::env::var("KASI_LIVE").is_err() || !cfg!(windows) {
        return;
    }
    let r = match check((0, 0, 0)) {
        Ok(Some(r)) => r,
        other => return println!("::warning::GitHub gave no release to try: {other:?}"),
    };
    println!("newest: {r:?}");
    assert_eq!(check(r.version), Ok(None));
    let d = std::env::temp_dir().join(format!("kasi-update-{}", std::process::id()));
    let f = fetch(&d, &r, || {});
    let got = f.rx.recv_timeout(std::time::Duration::from_secs(180)).expect("no answer");
    if got == Err(Trouble::Offline) {
        return println!("::warning::The download did not finish");
    }
    let p = got.unwrap();
    assert!(genuine(&p, &r));
    // One changed byte is enough to be refused.
    let mut b = std::fs::read(&p).unwrap();
    b[1000] ^= 1;
    std::fs::write(&p, b).unwrap();
    assert!(!genuine(&p, &r));
    assert_eq!(install(&p, &r), Err(Trouble::Damaged));
    assert!(!p.exists());
    tidy(&d);
    let _ = std::fs::remove_dir_all(d);
}
