use flit_core::i18n::S;
use flit_core::preview::{PropGroup, IMAGE_PX};
use flit_core::FsPath;
use flit_fileinfo::{Field, Info, Label, Section};
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

pub(crate) const COMMAND: &str = "--preview-info-worker";
const MEMORY_LIMIT: usize = 512 << 20;
const TIMEOUT: Duration = Duration::from_secs(6);
const TEXT_ROOM: u64 = 1 << 20;

pub(super) fn read(path: &FsPath, px: u32, current: impl Fn() -> bool) -> Option<Info> {
    let path = super::std_path(path);
    let px = px.clamp(1, IMAGE_PX);
    let room = u64::from(px) * u64::from(px) * 4 + TEXT_ROOM;
    let (status, bytes) = super::child::run(COMMAND, &[path.as_os_str(), OsStr::new(&px.to_string())], room, TIMEOUT, Some(MEMORY_LIMIT), current)?;
    if !status.success() {
        return None;
    }
    let mut info: Info = postcard::from_bytes(&bytes).ok()?;
    if info.cover.as_ref().is_some_and(|c| !(1..=px).contains(&c.width) || !(1..=px).contains(&c.height) || c.rgba.len() != (c.width * c.height * 4) as usize) {
        info.cover = None;
    }
    Some(info)
}

pub(crate) fn serve(path: Option<&OsStr>, px: Option<&OsStr>) -> i32 {
    #[cfg(windows)]
    {
        use std::io::Read;
        let mut ready = [0];
        if std::io::stdin().lock().read_exact(&mut ready).is_err() || ready != [1] {
            return 1;
        }
    }
    let info = path.zip(px.and_then(OsStr::to_str).and_then(|s| s.parse::<u32>().ok())).and_then(|(p, px)| flit_fileinfo::read(Path::new(p), px.clamp(1, IMAGE_PX)));
    let Some(bytes) = info.and_then(|i| postcard::to_stdvec(&i).ok()) else { return 1 };
    i32::from(std::io::stdout().lock().write_all(&bytes).is_err())
}

pub(super) fn groups(info: &Info) -> Vec<PropGroup> {
    info.groups.iter().map(|g| PropGroup { title: section(g.section).t().to_owned(), rows: g.rows.iter().map(|(label, value)| (self::label(label), self::value(value))).collect() }).collect()
}

pub(super) fn is_signature(group: &PropGroup) -> bool {
    group.title == section(Section::Signature).t()
}

fn label(label: &Label) -> String {
    match label {
        Label::Field(f) => field(*f).t().to_owned(),
        Label::Text(t) => t.clone(),
    }
}

fn value(value: &str) -> String {
    let word = match value {
        flit_fileinfo::YES => S::FileinfoValueYes,
        flit_fileinfo::NO => S::FileinfoValueNo,
        flit_fileinfo::PRESENT => S::FileinfoValuePresent,
        flit_fileinfo::REMOVED => S::FileinfoValueRemoved,
        flit_fileinfo::STATIC => S::FileinfoValueStatic,
        flit_fileinfo::DYNAMIC => S::FileinfoValueDynamic,
        flit_fileinfo::LITTLE_ENDIAN => S::FileinfoValueLittleEndian,
        flit_fileinfo::BIG_ENDIAN => S::FileinfoValueBigEndian,
        flit_fileinfo::WITH_DEBUG_INFO => S::FileinfoValueWithDebugInfo,
        flit_fileinfo::ATTACHED => S::FileinfoValueAttached,
        flit_fileinfo::DETACHED => S::FileinfoValueDetached,
        _ => return value.to_owned(),
    };
    word.t().to_owned()
}

fn section(s: Section) -> S {
    match s {
        Section::Book => S::FileinfoSectionBook,
        Section::Program => S::FileinfoSectionProgram,
        Section::Manifest => S::FileinfoSectionManifest,
        Section::Signature => S::FileinfoSectionSignature,
        Section::Dependencies => S::FileinfoSectionDependencies,
        Section::DelayedDependencies => S::FileinfoSectionDelayedDependencies,
        Section::Exports => S::FileinfoSectionExports,
        Section::Resources => S::FileinfoSectionResources,
        Section::Icons => S::FileinfoSectionIcons,
        Section::Contents => S::FileinfoSectionContents,
        Section::Certificate => S::FileinfoSectionCertificate,
    }
}

fn field(f: Field) -> S {
    match f {
        Field::Title => S::FileinfoFieldTitle,
        Field::Authors => S::FileinfoFieldAuthors,
        Field::Translators => S::FileinfoFieldTranslators,
        Field::Illustrators => S::FileinfoFieldIllustrators,
        Field::Series => S::FileinfoFieldSeries,
        Field::Publisher => S::FileinfoFieldPublisher,
        Field::Published => S::FileinfoFieldPublished,
        Field::Modified => S::FileinfoFieldModified,
        Field::Language => S::FileinfoFieldLanguage,
        Field::Genre => S::FileinfoFieldGenre,
        Field::Pages => S::FileinfoFieldPages,
        Field::Isbn => S::FileinfoFieldIsbn,
        Field::Identifier => S::FileinfoFieldIdentifier,
        Field::Description => S::FileinfoFieldDescription,
        Field::Rights => S::FileinfoFieldRights,
        Field::Producer => S::FileinfoFieldProducer,
        Field::Format => S::FileinfoFieldFormat,
        Field::Drm => S::FileinfoFieldDrm,
        Field::PageSize => S::FileinfoFieldPageSize,
        Field::Resolution => S::FileinfoFieldResolution,
        Field::Images => S::FileinfoFieldImages,
        Field::Number => S::FileinfoFieldNumber,
        Field::Volume => S::FileinfoFieldVolume,
        Field::Characters => S::FileinfoFieldCharacters,
        Field::FileDescription => S::FileinfoFieldFileDescription,
        Field::Product => S::FileinfoFieldProduct,
        Field::Company => S::FileinfoFieldCompany,
        Field::FileVersion => S::FileinfoFieldFileVersion,
        Field::ProductVersion => S::FileinfoFieldProductVersion,
        Field::Copyright => S::FileinfoFieldCopyright,
        Field::Trademarks => S::FileinfoFieldTrademarks,
        Field::OriginalName => S::FileinfoFieldOriginalName,
        Field::InternalName => S::FileinfoFieldInternalName,
        Field::Comments => S::FileinfoFieldComments,
        Field::Architecture => S::FileinfoFieldArchitecture,
        Field::BinaryKind => S::FileinfoFieldBinaryKind,
        Field::Subsystem => S::FileinfoFieldSubsystem,
        Field::Runtime => S::FileinfoFieldRuntime,
        Field::Built => S::FileinfoFieldBuilt,
        Field::MinimumOs => S::FileinfoFieldMinimumOs,
        Field::EntryPoint => S::FileinfoFieldEntryPoint,
        Field::ExecutionLevel => S::FileinfoFieldExecutionLevel,
        Field::UiAccess => S::FileinfoFieldUiAccess,
        Field::DpiAware => S::FileinfoFieldDpiAware,
        Field::LongPaths => S::FileinfoFieldLongPaths,
        Field::SupportedOs => S::FileinfoFieldSupportedOs,
        Field::Signature => S::FileinfoFieldSignature,
        Field::Signer => S::FileinfoFieldSigner,
        Field::SignedAt => S::FileinfoFieldSignedAt,
        Field::Interpreter => S::FileinfoFieldInterpreter,
        Field::SoName => S::FileinfoFieldSoName,
        Field::RunPath => S::FileinfoFieldRunPath,
        Field::BuildId => S::FileinfoFieldBuildId,
        Field::Stripped => S::FileinfoFieldStripped,
        Field::Linking => S::FileinfoFieldLinking,
        Field::Endianness => S::FileinfoFieldEndianness,
        Field::Compression => S::FileinfoFieldCompression,
        Field::ReadingDirection => S::FileinfoFieldReadingDirection,
        Field::DefaultTopic => S::FileinfoFieldDefaultTopic,
        Field::Topics => S::FileinfoFieldTopics,
        Field::Subject => S::FileinfoFieldSubject,
        Field::Keywords => S::FileinfoFieldKeywords,
        Field::Created => S::FileinfoFieldCreated,
        Field::Issuer => S::FileinfoFieldIssuer,
        Field::ValidFrom => S::FileinfoFieldValidFrom,
        Field::ValidTo => S::FileinfoFieldValidTo,
        Field::SerialNumber => S::FileinfoFieldSerialNumber,
        Field::PublicKey => S::FileinfoFieldPublicKey,
        Field::ThumbprintSha1 => S::FileinfoFieldThumbprintSha1,
        Field::ThumbprintSha256 => S::FileinfoFieldThumbprintSha256,
        Field::SelfSigned => S::FileinfoFieldSelfSigned,
        Field::Certificates => S::FileinfoFieldCertificates,
        Field::Digest => S::FileinfoFieldDigest,
        Field::SignedContent => S::FileinfoFieldSignedContent,
        Field::PrivateKey => S::FileinfoFieldPrivateKey,
        Field::KeyId => S::FileinfoFieldKeyId,
        Field::IssuedTo => S::FileinfoFieldIssuedTo,
    }
}
