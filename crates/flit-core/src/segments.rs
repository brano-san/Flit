pub fn set_stem(name: &str) -> Option<&str> {
    let (base, ext) = name.rsplit_once('.')?;
    let number = ext.len() == 3 && ext.bytes().all(|c| c.is_ascii_digit()) && ext != "000";
    (!base.is_empty() && (number || ext.eq_ignore_ascii_case("crc"))).then_some(base)
}

pub fn part_count(bytes: u64, size: u64) -> Option<u64> {
    let size = std::num::NonZeroU64::new(size)?;
    let count = bytes.div_ceil(size.get()).max(1);
    (count <= 999).then_some(count)
}
