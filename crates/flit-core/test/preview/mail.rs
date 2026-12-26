use super::*;

const PLAIN: &[u8] = b"From: sender@example.invalid\r\nTo: recipient@example.invalid\r\nSubject: Sample EML\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nThis is a sample email file.\r\nSecond line.\r\n\r\nNext paragraph.\r\n";

fn rich() -> Vec<u8> {
    let mut m = String::new();
    m.push_str("From: =?UTF-8?B?0JjQstCw0L0=?= <ivan@example.invalid>\n");
    m.push_str("To: team@example.invalid,\n\tboss@example.invalid\n");
    m.push_str("Subject: =?UTF-8?Q?=D0=9F=D1=80=D0=B8=D0=B2=D0=B5=D1=82?= =?UTF-8?Q?_=D0=BC=D0=B8=D1=80?= today\n");
    m.push_str("Date: Thu, 17 Dec 2026 10:00:00 +0300\n");
    m.push_str("Content-Type: multipart/mixed; boundary=\"outer\"\n\n");
    m.push_str("preamble\n--outer\nContent-Type: multipart/alternative; boundary=inner\n\n");
    m.push_str("--inner\nContent-Type: text/plain; charset=windows-1251\nContent-Transfer-Encoding: quoted-printable\n\n=CF=F0=E8=E2=E5=F2 plain=\n text\n");
    m.push_str("--inner\nContent-Type: text/html; charset=utf-8\nContent-Transfer-Encoding: base64\n\n");
    m.push_str("PGh0bWw+PGhlYWQ+PHN0eWxlPnAge2NvbG9yOiByZWR9PC9zdHlsZT48L2hlYWQ+PGJvZHk+PHA+\nSGVsbG8gPGI+d29ybGQ8L2I+PC9wPjwvYm9keT48L2h0bWw+\n");
    m.push_str("--inner--\n");
    m.push_str("--outer\nContent-Type: application/pdf\nContent-Disposition: attachment; filename*=utf-8''%D0%BE%D1%82%D1%87%D1%91%D1%82.pdf\nContent-Transfer-Encoding: base64\n\nAAECAwQFBgcICQ==\n");
    m.push_str("--outer\nContent-Type: text/plain; name=\"notes.txt\"\nContent-Disposition: attachment\n\nkept apart\n");
    m.push_str("--outer--\nepilogue\n");
    m.into_bytes()
}

#[test]
fn a_plain_message_shows_its_headers_and_paragraphs() {
    let mail = parse(PLAIN);
    assert_eq!(mail.fields, vec![(Field::From, "sender@example.invalid".to_owned()), (Field::To, "recipient@example.invalid".to_owned()), (Field::Subject, "Sample EML".to_owned())]);
    assert_eq!(mail.text.as_deref(), Some("This is a sample email file.\r\nSecond line.\r\n\r\nNext paragraph.\r\n"));
    let doc = doc(PLAIN, false, false, || true).unwrap();
    assert!(doc.text.contains("sender@example.invalid") && doc.text.contains("Sample EML"), "{}", doc.text);
    assert!(doc.text.contains("This is a sample email file.\nSecond line.") && doc.text.contains("Next paragraph."), "{}", doc.text);
    assert!(doc.wrap && doc.html.is_none() && !doc.truncated);
}

#[test]
fn multipart_messages_prefer_html_and_list_attachments() {
    let mail = parse(&rich());
    assert_eq!(mail.fields.iter().find(|(f, _)| *f == Field::From).map(|(_, v)| v.as_str()), Some("Иван <ivan@example.invalid>"));
    assert_eq!(mail.fields.iter().find(|(f, _)| *f == Field::To).map(|(_, v)| v.as_str()), Some("team@example.invalid, boss@example.invalid"));
    assert_eq!(mail.fields.iter().find(|(f, _)| *f == Field::Subject).map(|(_, v)| v.as_str()), Some("Привет мир today"));
    assert_eq!(mail.text.as_deref(), Some("Привет plain text"));
    assert!(mail.html.as_deref().is_some_and(|h| h.contains("Hello <b>world</b>")));
    assert_eq!(mail.attachments, vec![("отчёт.pdf".to_owned(), 10), ("notes.txt".to_owned(), 10)]);
    let doc = doc(&rich(), false, false, || true).unwrap();
    assert!(doc.text.contains("Hello world") && !doc.text.contains("color") && !doc.text.contains("plain text"), "{}", doc.text);
    assert!(doc.text.contains("отчёт.pdf") && doc.text.contains("notes.txt"), "{}", doc.text);
}

#[test]
fn broken_messages_still_give_a_document() {
    for bytes in [&b""[..], b"no headers at all", b"Content-Type: multipart/mixed; boundary=x\n\n--x\nContent-Type: text/plain\n\nunterminated", b"Subject: =?bogus?X?abc?= =?utf-8?B?***?=\n\nbody"] {
        assert!(doc(bytes, true, false, || true).is_some_and(|d| d.truncated));
    }
    assert_eq!(parse(b"Content-Type: multipart/mixed; boundary=x\n\n--x\nContent-Type: text/plain\n\nunterminated").text.as_deref(), Some("unterminated"));
    assert_eq!(words("=?bogus?X?abc?= plain"), "=?bogus?X?abc?= plain");
    assert!(doc(PLAIN, false, false, || false).is_none());
}

#[test]
fn html_messages_keep_the_text_after_tags_that_only_resemble_head() {
    let message = |body: &str| doc(format!("Content-Type: text/html; charset=utf-8\n\n{body}").as_bytes(), false, false, || true).unwrap().text;
    let text = message("<p>before</p><header>Banner</header><p>IMPORTANT TEXT</p>");
    assert!(text.contains("before") && text.contains("Banner") && text.contains("IMPORTANT TEXT"), "{text}");
    let text = message("<html><head><meta name=x><p>OPEN HEAD</p>");
    assert!(text.contains("OPEN HEAD"), "{text}");
    let text = message("<HEAD lang=en><title>hidden</title></HEAD ><p>shown</p><style>p{color:red}</style ><p>end</p>");
    assert!(text.contains("shown") && text.contains("end") && !text.contains("hidden") && !text.contains("color"), "{text}");
}

fn attachment(disposition: &str) -> String {
    let mail = parse(format!("Content-Type: application/pdf\nContent-Disposition: attachment; {disposition}\n\nx").as_bytes());
    mail.attachments[0].0.clone()
}

#[test]
fn continued_file_names_are_decoded_after_their_pieces_are_joined() {
    for (disposition, expected) in [
        ("filename*0*=windows-1251''%CF%F0%E8; filename*1*=%E2%E5%F2.pdf", "Привет.pdf"),
        ("filename*1*=%E2%E5%F2.pdf; filename*0*=windows-1251''%CF%F0%E8", "Привет.pdf"),
        ("filename*0*=utf-8'ru'%D0%9F%D1; filename*1*=%80%D0%B8.pdf", "При.pdf"),
        ("filename*0*=utf-8''%D0%9F; filename*1=\"50% it's 'x'\"; filename*2*=%D1%80'q'.pdf", "П50% it's 'x'р'q'.pdf"),
        ("filename*0=\"plain\"; filename*1=\"_name.pdf\"", "plain_name.pdf"),
        ("filename*0=\"Annual report \"; filename*1=\"2026.pdf\"", "Annual report 2026.pdf"),
        ("filename*=%D1%80.pdf", "р.pdf"),
        ("filename=\"copy.pdf\"; filename*0*=utf-8''%D1%80; filename*1*=.pdf", "copy.pdf"),
    ] {
        assert_eq!(attachment(disposition), expected, "{disposition}");
    }
}

#[test]
fn adjacent_encoded_words_share_a_character_split_between_them() {
    assert_eq!(words("=?UTF-8?Q?=D0=9F=D1?= =?utf-8?B?gNC4?= end"), "При end");
    assert_eq!(words("=?UTF-8?Q?=D0=9F?= and =?UTF-8?Q?=D1=80?="), "П and р");
    assert_eq!(words("=?windows-1251?Q?=CF?= =?UTF-8?Q?=D1=80?="), "Пр");
    assert_eq!(words("=?ISO-2022-JP?B?GyRCRnxLXBsoQg==?= =?ISO-2022-JP?B?GyRCOGwbKEI=?="), "日本語");
}

#[test]
fn a_body_without_a_charset_is_read_in_its_own_encoding() {
    let mut mail = b"Subject: x\nContent-Type: text/plain\n\n".to_vec();
    mail.extend_from_slice(&encoding_rs::WINDOWS_1251.encode("Добрый день, высылаю договор.").0);
    assert_eq!(parse(&mail).text.as_deref(), Some("Добрый день, высылаю договор."));
}

#[test]
fn a_body_without_a_charset_keeps_its_last_letter() {
    for (encoding, letter) in [("8bit", &b"\xE9"[..]), ("quoted-printable", b"=E9")] {
        let head = format!("Subject: x\nContent-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain\nContent-Transfer-Encoding: {encoding}\n\nMeet me at the caf");
        let mail = [head.as_bytes(), letter, b"\n--b--\n"].concat();
        assert_eq!(parse(&mail).text.as_deref(), Some("Meet me at the caf\u{E9}"), "{encoding}");
    }
}
