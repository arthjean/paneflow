use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
use std::path::Path;

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_FUNCTION, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, GENERIC_ALL, GENERIC_EXECUTE,
    GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION,
    GetKernelObjectSecurity, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorSacl, INHERIT_ONLY_ACE, INHERITED_ACE, InitializeSecurityDescriptor,
    LABEL_SECURITY_INFORMATION, NO_PROPAGATE_INHERIT_ACE, OBJECT_INHERIT_ACE,
    SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR,
    SetKernelObjectSecurity, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    SetSecurityDescriptorSacl,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, ExtendedFileIdType, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_EXTD_DIR_INFO, FILE_ID_INFO,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileIdExtdDirectoryInfo, FileIdInfo, GetFileInformationByHandleEx,
    OpenFileById, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{
    ACCESS_FILTER_SECURITY_INFORMATION, SECURITY_DESCRIPTOR_REVISION,
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};

use super::windows::{Folder, PANE_INTEGRITY};

const ALLOWED: u8 = 0;
const DENIED: u8 = 1;
const ALLOWED_IF: u8 = 9;
const DENIED_IF: u8 = 10;
const LABEL: u8 = 17;
const FILTER: u8 = 21;
const EVERY_DENIAL: [u8; 4] = [1, 6, 10, 12];

const FILTERS: u32 = ACCESS_FILTER_SECURITY_INFORMATION as u32;

const OURS: &str = "paneflow";
const LABEL_BEFORE: &str = "paneflow_label_";
const OURS_WHERE_INHERITANCE_WAS_NOT_MARKED: &str = "paneflow_unmarked";

const WRITABLE: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;

const FOLDERS_BELOW: u8 = CONTAINER_INHERIT_ACE as u8;
const FILES_BELOW: u8 = OBJECT_INHERIT_ACE as u8;
const EVERYTHING_BELOW: u8 = (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8;

const SANDBOX_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 9];
const SANDBOX_FAMILY: u32 = 1347;
const OF_A_PANE: u32 = 1;
const OF_A_FOLDER: u32 = 2;

const NAME_SURROGATE: u32 = 0x2000_0000;

pub(super) type FileId = u128;

pub(super) fn open_folder(folder: &Path, access: u32) -> Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(folder)
}

pub(super) fn identity_of(file: &File) -> Result<(u64, FileId)> {
    let mut identity: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut identity).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if read == 0 {
        return Err(Error::last_os_error());
    }
    Ok((
        identity.VolumeSerialNumber,
        FileId::from_le_bytes(identity.FileId.Identifier),
    ))
}

pub(super) struct Volume(pub(super) File);

impl Volume {
    pub(super) fn open(&self, id: FileId, access: u32) -> Result<File> {
        let sought = FILE_ID_DESCRIPTOR {
            dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: ExtendedFileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 {
                ExtendedFileId: FILE_ID_128 {
                    Identifier: id.to_le_bytes(),
                },
            },
        };
        let found = unsafe {
            OpenFileById(
                self.0.as_raw_handle(),
                &sought,
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            )
        };
        if found == INVALID_HANDLE_VALUE {
            Err(Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_handle(found) })
        }
    }

    fn open_rights(&self, id: FileId) -> Result<(File, bool)> {
        match self.open(id, READ_CONTROL | WRITE_DAC | WRITE_OWNER) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => self
                .open(id, READ_CONTROL | WRITE_DAC)
                .map(|file| (file, false)),
            opened => opened.map(|file| (file, true)),
        }
    }

    fn children(&self, folder: FileId) -> Result<Vec<Found>> {
        let folder = self.open(folder, FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)?;
        let mut buffer = vec![0_u64; 8192];
        let mut children = Vec::new();
        loop {
            let read = unsafe {
                GetFileInformationByHandleEx(
                    folder.as_raw_handle(),
                    FileIdExtdDirectoryInfo,
                    buffer.as_mut_ptr().cast(),
                    std::mem::size_of_val(buffer.as_slice()) as u32,
                )
            };
            if read == 0 {
                let error = Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                    Ok(children)
                } else {
                    Err(error)
                };
            }
            let mut at = buffer.as_ptr().cast::<u8>();
            loop {
                let entry = unsafe { &*at.cast::<FILE_ID_EXTD_DIR_INFO>() };
                let name = unsafe {
                    std::slice::from_raw_parts(
                        (&raw const entry.FileName).cast::<u16>(),
                        entry.FileNameLength as usize / 2,
                    )
                };
                const DOT: u16 = b'.' as u16;
                if !matches!(name, [DOT] | [DOT, DOT]) {
                    let leads_away = entry.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                        && entry.ReparsePointTag & NAME_SURROGATE != 0;
                    children.push(Found {
                        id: FileId::from_le_bytes(entry.FileId.Identifier),
                        is_folder: entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                        is_listed: entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0
                            && !leads_away,
                    });
                }
                if entry.NextEntryOffset == 0 {
                    break;
                }
                at = unsafe { at.add(entry.NextEntryOffset as usize) };
            }
        }
    }

    pub(super) fn everything_in(&self, root: FileId) -> Vec<FileId> {
        let mut found = vec![root];
        let mut folders = vec![root];
        while let Some(folder) = folders.pop() {
            for child in self.children(folder).unwrap_or_default() {
                found.push(child.id);
                if child.is_listed {
                    folders.push(child.id);
                }
            }
        }
        found
    }
}

struct Found {
    id: FileId,
    is_folder: bool,
    is_listed: bool,
}

const EXISTS: u8 = 0x87;
const DOES_NOT_EXIST: u8 = 0x8d;

fn if_an_attribute(is_there: u8, name: &str) -> Vec<u8> {
    const LOCAL_ATTRIBUTE: u8 = 0xf8;
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut condition = b"artx".to_vec();
    condition.push(LOCAL_ATTRIBUTE);
    condition.extend((name.len() as u32).to_le_bytes());
    condition.extend(name);
    condition.push(is_there);
    condition.resize(condition.len().next_multiple_of(4), 0);
    condition
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Entry(Vec<u8>);

impl Entry {
    fn new(kind: u8, flags: u8, mask: u32, sid: &[u8]) -> Self {
        let size = 8 + sid.len();
        let mut bytes = vec![kind, flags];
        bytes.extend((size as u16).to_le_bytes());
        bytes.extend(mask.to_le_bytes());
        bytes.extend(sid);
        Self(bytes)
    }

    fn signed(kind: u8, flags: u8, mask: u32, sid: &[u8], signature: &str) -> Self {
        let mut entry = Self::new(kind, flags, mask, sid);
        let is_there = if kind == FILTER {
            EXISTS
        } else {
            DOES_NOT_EXIST
        };
        entry.0.extend(if_an_attribute(is_there, signature));
        let size = entry.0.len() as u16;
        entry.0[2..4].copy_from_slice(&size.to_le_bytes());
        entry
    }

    fn signature(&self) -> Option<String> {
        if !matches!(self.kind(), ALLOWED_IF | DENIED_IF) {
            return None;
        }
        let condition = self.0.get(8 + self.sid().len()..)?;
        let length = u32::from_le_bytes(condition.get(5..9)?.try_into().ok()?) as usize;
        let name: Vec<u16> = condition
            .get(9..9 + length)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|unit| u16::from_le_bytes(*unit))
            .collect();
        let name = String::from_utf16(&name).ok()?;
        (name.starts_with(OURS) && if_an_attribute(DOES_NOT_EXIST, &name) == condition)
            .then_some(name)
    }

    fn our_filter(origin: u8, everyone: &[u8]) -> Self {
        Self::signed(
            FILTER,
            FOLDERS_BELOW | origin,
            FILE_ALL_ACCESS & !FILE_DELETE_CHILD,
            everyone,
            OURS,
        )
    }

    fn our_filter_on_one_folder(everyone: &[u8]) -> Self {
        let mut filter = Self::our_filter(0, everyone);
        filter.0[1] = 0;
        filter
    }

    fn is_our_filter(&self) -> bool {
        self.kind() == FILTER
            && self.0.get(8 + self.sid().len()..) == Some(&if_an_attribute(EXISTS, OURS))
    }

    fn is_signed(&self) -> bool {
        self.signature().is_some()
    }

    fn remembering(label: Option<&Self>, user: &[u8]) -> Self {
        let label = label.map_or(&[][..], |label| &label.0);
        let label: String = label.iter().map(|byte| format!("{byte:02x}")).collect();
        Self::signed(
            ALLOWED_IF,
            0,
            READ_CONTROL,
            user,
            &format!("{LABEL_BEFORE}{label}"),
        )
    }

    fn label_before(&self) -> Option<Option<Self>> {
        let signature = self.signature()?;
        let label = signature.strip_prefix(LABEL_BEFORE)?;
        if label.is_empty() {
            return Some(None);
        }
        let bytes = (0..label.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(label.get(at..at + 2)?, 16).ok())
            .collect::<Option<Vec<_>>>()?;
        let size = u16::from_le_bytes(bytes.get(2..4)?.try_into().ok()?);
        let label = Self(bytes);
        let is_label = usize::from(size) == label.0.len()
            && label.0.len() == 20
            && label.kind() == LABEL
            && label.sid().len() == 12;
        is_label.then_some(Some(label))
    }

    fn kind(&self) -> u8 {
        self.0[0]
    }

    fn flags(&self) -> u8 {
        self.0[1]
    }

    fn mask(&self) -> u32 {
        u32::from_le_bytes([self.0[4], self.0[5], self.0[6], self.0[7]])
    }

    fn sid(&self) -> &[u8] {
        match self.kind() {
            ALLOWED | DENIED | ALLOWED_IF | DENIED_IF | LABEL | FILTER => {
                let length = 8 + 4 * usize::from(self.0[9]);
                self.0.get(8..8 + length).unwrap_or_default()
            }
            _ => &[],
        }
    }

    fn is_inherited(&self) -> bool {
        u32::from(self.flags()) & INHERITED_ACE != 0
    }

    fn applies(&self, inherited_by: u8) -> bool {
        u32::from(self.flags()) & INHERIT_ONLY_ACE == 0
            && self.flags() & inherited_by == inherited_by
    }

    fn passed_down(&self, to_a_folder: bool) -> Option<Self> {
        let below = self.flags() & EVERYTHING_BELOW;
        let stops_there = u32::from(self.flags()) & NO_PROPAGATE_INHERIT_ACE != 0;
        let flags = if !to_a_folder {
            (below & FILES_BELOW != 0).then_some(0)?
        } else if below & FOLDERS_BELOW != 0 {
            if stops_there { 0 } else { below }
        } else {
            (below != 0 && !stops_there).then_some(below | INHERIT_ONLY_ACE as u8)?
        };
        let mut passed = self.clone();
        passed.0[1] = flags | INHERITED_ACE as u8;
        Some(passed)
    }

    fn names_a(&self, kind: u32) -> bool {
        let sid = self.sid();
        let part = |at: usize| sid.get(at..at + 4).map(<[u8]>::to_vec);
        sid.get(2..8) == Some(&SANDBOX_AUTHORITY)
            && part(8) == Some(SANDBOX_FAMILY.to_le_bytes().to_vec())
            && part(12) == Some(kind.to_le_bytes().to_vec())
    }

    fn level(&self) -> u32 {
        let sid = self.sid();
        sid.get(8..12)
            .and_then(|level| level.try_into().ok())
            .map_or(u32::MAX, u32::from_le_bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rights {
    control: u16,
    access: Option<Vec<Entry>>,
    label: Option<Entry>,
    filters: Option<Vec<Entry>>,
}

fn entries_of(list: *const ACL) -> Vec<Entry> {
    let mut at = unsafe { list.cast::<u8>().add(std::mem::size_of::<ACL>()) };
    (0..unsafe { (*list).AceCount })
        .map(|_| {
            let size = usize::from(unsafe { (*at.cast::<ACE_HEADER>()).AceSize });
            let entry = Entry(unsafe { std::slice::from_raw_parts(at, size) }.to_vec());
            at = unsafe { at.add(size) };
            entry
        })
        .collect()
}

fn list_of(entries: &[Entry]) -> Result<Vec<u64>> {
    let size =
        std::mem::size_of::<ACL>() + entries.iter().map(|entry| entry.0.len()).sum::<usize>();
    let header = ACL {
        AclRevision: if entries.iter().any(|entry| (5..=8).contains(&entry.kind())) {
            4
        } else {
            ACL_REVISION as u8
        },
        Sbz1: 0,
        AclSize: u16::try_from(size)
            .map_err(|_| Error::other("its list of permissions is full"))?,
        AceCount: entries.len() as u16,
        Sbz2: 0,
    };
    let mut list = vec![0_u64; size.div_ceil(8)];
    let mut at = list.as_mut_ptr().cast::<u8>();
    unsafe {
        at.cast::<ACL>().write(header);
        at = at.add(std::mem::size_of::<ACL>());
        for entry in entries {
            std::ptr::copy_nonoverlapping(entry.0.as_ptr(), at, entry.0.len());
            at = at.add(entry.0.len());
        }
    }
    Ok(list)
}

fn done(outcome: i32) -> Result<()> {
    if outcome == 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Rights {
    pub(super) fn of(file: &File) -> Result<Self> {
        let read = answer_of_a_disk(Request::ReadFilters).and_then(|()| Self::read(file, FILTERS));
        match read {
            Err(error) if is_not_supported(&error) => Ok(Self {
                filters: None,
                ..Self::read(file, 0)?
            }),
            read => read,
        }
    }

    fn read(file: &File, filters: u32) -> Result<Self> {
        let mut descriptor = vec![0_u64; 128];
        loop {
            let size = std::mem::size_of_val(descriptor.as_slice()) as u32;
            let mut needed = 0;
            let read = unsafe {
                GetKernelObjectSecurity(
                    file.as_raw_handle(),
                    DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION | filters,
                    descriptor.as_mut_ptr().cast(),
                    size,
                    &mut needed,
                )
            };
            if read != 0 {
                break;
            }
            let error = Error::last_os_error();
            if needed <= size {
                return Err(error);
            }
            descriptor.resize((needed as usize).div_ceil(8), 0);
        }
        let descriptor = descriptor.as_mut_ptr().cast();
        let (mut control, mut revision) = (0, 0);
        let (mut access, mut labels) = (std::ptr::null_mut(), std::ptr::null_mut());
        let (mut present, mut defaulted) = (0, 0);
        unsafe {
            done(GetSecurityDescriptorControl(
                descriptor,
                &mut control,
                &mut revision,
            ))?;
            done(GetSecurityDescriptorDacl(
                descriptor,
                &mut present,
                &mut access,
                &mut defaulted,
            ))?;
            done(GetSecurityDescriptorSacl(
                descriptor,
                &mut present,
                &mut labels,
                &mut defaulted,
            ))?;
        }
        let labels = if present == 0 || labels.is_null() {
            Vec::new()
        } else {
            entries_of(labels)
        };
        Ok(Self {
            control: control & (SE_DACL_AUTO_INHERITED | SE_DACL_PROTECTED),
            access: (!access.is_null()).then(|| entries_of(access)),
            label: labels.iter().find(|entry| entry.kind() == LABEL).cloned(),
            filters: Some(
                labels
                    .into_iter()
                    .filter(|entry| entry.kind() == FILTER)
                    .collect(),
            ),
        })
    }

    fn give(&self, file: &File, access: &[Entry]) -> Result<()> {
        let mut list = list_of(access)?;
        let kept = if self.control & SE_DACL_AUTO_INHERITED == 0 {
            0
        } else {
            SE_DACL_AUTO_INHERITED | SE_DACL_AUTO_INHERIT_REQ
        } | self.control & SE_DACL_PROTECTED;
        let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let descriptor = (&raw mut descriptor).cast();
        unsafe {
            done(InitializeSecurityDescriptor(
                descriptor,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            done(SetSecurityDescriptorDacl(
                descriptor,
                1,
                list.as_mut_ptr().cast(),
                0,
            ))?;
            done(SetSecurityDescriptorControl(
                descriptor,
                SE_DACL_AUTO_INHERITED | SE_DACL_AUTO_INHERIT_REQ | SE_DACL_PROTECTED,
                kept,
            ))?;
            done(SetKernelObjectSecurity(
                file.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                descriptor,
            ))
        }
    }

    fn is_lowered(&self, integrity: u32, is_folder: bool) -> bool {
        let below = if is_folder { EVERYTHING_BELOW } else { 0 };
        self.label
            .as_ref()
            .is_some_and(|label| label.applies(below) && label.level() <= integrity)
    }

    fn gives_a_label(&self, to_a_folder: bool) -> bool {
        self.label
            .as_ref()
            .is_some_and(|label| label.passed_down(to_a_folder).is_some())
    }

    fn is_what_a_new_one_gets_in(&self, folder: &Self, is_folder: bool) -> bool {
        let given = folder.access.iter().flatten().filter_map(|entry| {
            let mut given = entry.passed_down(is_folder)?;
            given.0[1] &= !(INHERITED_ACE as u8);
            Some(given)
        });
        self.control == 0 && self.access.iter().flatten().cloned().eq(given)
    }

    fn with_inheritance_marked(
        &self,
        folder: Option<&Self>,
        is_folder: bool,
        is_root: bool,
    ) -> Option<Self> {
        let is_given =
            folder.is_some_and(|folder| self.is_what_a_new_one_gets_in(folder, is_folder));
        if self.control & SE_DACL_AUTO_INHERITED != 0
            || !(is_given || is_root || self.control & SE_DACL_PROTECTED != 0)
        {
            return None;
        }
        let mut marked = self.clone();
        marked.control |= SE_DACL_AUTO_INHERITED;
        if is_given {
            for entry in marked.access.iter_mut().flatten() {
                entry.0[1] |= INHERITED_ACE as u8;
            }
        }
        Some(marked)
    }

    fn keeps_our_filter(&self) -> bool {
        self.filters.iter().flatten().any(Entry::is_our_filter)
    }

    fn passes_on_our_filter(&self) -> bool {
        self.filters
            .iter()
            .flatten()
            .any(|entry| entry.is_our_filter() && entry.applies(FOLDERS_BELOW))
    }

    fn filters_of_others(&self) -> Vec<Entry> {
        let filters = self.filters.iter().flatten();
        filters
            .filter(|entry| !entry.is_our_filter())
            .cloned()
            .collect()
    }

    fn has_marks(&self) -> bool {
        self.keeps_our_filter()
            || self.access.as_ref().is_some_and(|access| {
                access.iter().any(|entry| {
                    entry.is_signed() && (entry.names_a(OF_A_FOLDER) || entry.names_a(OF_A_PANE))
                })
            })
    }
}

fn label(file: &File, label: Option<&Entry>) -> Result<()> {
    let label = label.map(std::slice::from_ref).unwrap_or_default();
    set_system_entries(file, LABEL_SECURITY_INFORMATION, label)
}

fn set_system_entries(file: &File, what: u32, entries: &[Entry]) -> Result<()> {
    let mut list = list_of(entries)?;
    let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let descriptor = (&raw mut descriptor).cast();
    unsafe {
        done(InitializeSecurityDescriptor(
            descriptor,
            SECURITY_DESCRIPTOR_REVISION,
        ))?;
        done(SetSecurityDescriptorSacl(
            descriptor,
            i32::from(!entries.is_empty()),
            list.as_mut_ptr().cast(),
            0,
        ))?;
        done(SetKernelObjectSecurity(
            file.as_raw_handle(),
            what,
            descriptor,
        ))
    }
}

fn set_filters(file: &File, filters: &[Entry]) -> Result<()> {
    answer_of_a_disk(Request::SetFilters)?;
    set_system_entries(file, FILTERS, filters)
}

fn is_not_supported(error: &Error) -> bool {
    error.kind() == ErrorKind::Unsupported
        || matches!(
            error.raw_os_error().map(i32::cast_unsigned),
            Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED)
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Request {
    ReadFilters,
    SetFilters,
}

#[cfg(not(test))]
fn answer_of_a_disk(_request: Request) -> Result<()> {
    Ok(())
}

#[cfg(test)]
use seams::{answer_of_a_disk, close_step};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    FilterAndEntry,
    EntryAlone,
}

struct Walk {
    is_first: bool,
    refusal: Refusal,
}

pub(super) struct Opened {
    pub(super) files: Vec<FileId>,
    pub(super) refusal: Refusal,
}

pub(super) struct Sandbox {
    pub(super) sid: Vec<u8>,
    pub(super) everyone: Vec<u8>,
    pub(super) user: Vec<u8>,
    pub(super) level: Vec<u8>,
    pub(super) integrity: Option<u32>,
    pub(super) default_access: Vec<Entry>,
}

fn was_not_marked(access: &[Entry]) -> bool {
    access
        .iter()
        .any(|entry| entry.signature().as_deref() == Some(OURS_WHERE_INHERITANCE_WAS_NOT_MARKED))
}

struct Closed {
    label: Option<Entry>,
}

struct Waiting {
    id: FileId,
    is_start: bool,
    may_list: bool,
    label: Option<Entry>,
}

pub(super) fn entries_in(list: *const ACL) -> Vec<Entry> {
    entries_of(list)
        .into_iter()
        .map(|mut entry| {
            let mut mask = entry.mask();
            for (generic, exact) in [
                (GENERIC_ALL, FILE_ALL_ACCESS),
                (GENERIC_READ, FILE_GENERIC_READ),
                (GENERIC_WRITE, FILE_GENERIC_WRITE),
                (GENERIC_EXECUTE, FILE_GENERIC_EXECUTE),
            ] {
                if mask & generic != 0 {
                    mask = mask & !generic | exact;
                }
            }
            entry.0[4..8].copy_from_slice(&mask.to_le_bytes());
            entry
        })
        .collect()
}

impl Sandbox {
    fn lets_write(&self, access: &[Entry], is_folder: bool) -> bool {
        let below = if is_folder { EVERYTHING_BELOW } else { 0 };
        access.iter().any(|entry| {
            matches!(entry.kind(), ALLOWED | ALLOWED_IF)
                && entry.sid() == self.sid
                && entry.applies(below)
                && entry.mask() & WRITABLE == WRITABLE
        })
    }

    fn is_our_refusal(&self, entry: &Entry) -> bool {
        entry.kind() == DENIED_IF && entry.is_signed() && entry.sid() == self.everyone
    }

    fn is_our_ownership(&self, entry: &Entry) -> bool {
        entry.kind() == ALLOWED_IF && entry.is_signed() && entry.sid() == self.user
    }

    fn stands_in_for_default_access(&self, entry: &Entry) -> bool {
        self.is_our_ownership(entry) && entry.mask() == FILE_ALL_ACCESS
    }

    fn was_made_with_nothing_to_inherit(&self, access: &[Entry]) -> bool {
        access
            .iter()
            .any(|entry| self.stands_in_for_default_access(entry) && entry.applies(0))
    }

    fn default_access_below(&self, access: &[Entry], origin: u8, signature: &str) -> Option<Entry> {
        if access
            .iter()
            .any(|entry| self.stands_in_for_default_access(entry))
        {
            return None;
        }
        let passed_down = access
            .iter()
            .filter(|entry| !entry.is_signed() && !entry.names_a(OF_A_FOLDER))
            .fold(0, |passed_down, entry| {
                passed_down | entry.flags() & EVERYTHING_BELOW
            });
        let missing = match passed_down {
            0 => EVERYTHING_BELOW,
            FOLDERS_BELOW => FILES_BELOW,
            _ => return None,
        };
        Some(Entry::signed(
            ALLOWED_IF,
            missing | INHERIT_ONLY_ACE as u8 | origin,
            FILE_ALL_ACCESS,
            &self.user,
            signature,
        ))
    }

    fn keeps_others_from_deleting(&self, access: &[Entry]) -> bool {
        access
            .iter()
            .take_while(|entry| {
                EVERY_DENIAL.contains(&entry.kind())
                    || entry.mask() & (FILE_DELETE_CHILD | GENERIC_ALL) == 0
            })
            .any(|entry| self.is_our_refusal(entry) && entry.applies(CONTAINER_INHERIT_ACE as u8))
    }

    pub(super) fn is_complete_on(&self, rights: &Rights, refusal: Refusal) -> bool {
        rights.access.as_ref().is_some_and(|access| {
            self.lets_write(access, true) && self.keeps_others_from_deleting(access)
        }) && (refusal == Refusal::EntryAlone || rights.passes_on_our_filter())
            && self
                .integrity
                .is_none_or(|integrity| rights.is_lowered(integrity, true))
    }

    pub(super) fn has_opened(&self, rights: &Rights) -> bool {
        rights
            .access
            .as_ref()
            .is_some_and(|access| access.iter().any(|entry| entry.sid() == self.sid))
    }

    fn opened(
        &self,
        rights: &Rights,
        access: &[Entry],
        signature: &str,
        is_root: bool,
        is_folder: bool,
        take_ownership: bool,
    ) -> Vec<Entry> {
        let is_explicit = is_root
            || rights.control & (SE_DACL_AUTO_INHERITED | SE_DACL_PROTECTED)
                != SE_DACL_AUTO_INHERITED;
        let origin = if is_explicit { 0 } else { INHERITED_ACE as u8 };
        let below = if is_folder { EVERYTHING_BELOW } else { 0 };
        let mut opened = access.to_vec();
        let allowances = opened
            .iter()
            .position(|entry| {
                let is_denial = EVERY_DENIAL.contains(&entry.kind());
                if is_explicit {
                    !is_denial || entry.is_inherited()
                } else {
                    !is_denial && entry.is_inherited()
                }
            })
            .unwrap_or(opened.len());
        if is_folder && let Some(entry) = self.default_access_below(access, origin, signature) {
            opened.insert(allowances, entry);
        }
        if take_ownership {
            opened.insert(
                allowances,
                Entry::signed(
                    ALLOWED_IF,
                    below | origin,
                    WRITE_OWNER,
                    &self.user,
                    signature,
                ),
            );
        }
        if !self.lets_write(access, is_folder) {
            opened.insert(
                allowances,
                Entry::signed(ALLOWED_IF, below | origin, WRITABLE, &self.sid, signature),
            );
        }
        if is_folder && !self.keeps_others_from_deleting(access) {
            let origin = if access.iter().all(Entry::is_inherited) {
                origin
            } else {
                0
            };
            opened.insert(
                0,
                Entry::signed(
                    DENIED_IF,
                    CONTAINER_INHERIT_ACE as u8 | origin,
                    FILE_DELETE_CHILD,
                    &self.everyone,
                    signature,
                ),
            );
        }
        opened
    }

    fn lowered(&self, is_folder: bool, is_root: bool) -> Entry {
        let below = if is_folder { EVERYTHING_BELOW } else { 0 };
        let origin = if is_root { 0 } else { INHERITED_ACE as u8 };
        Entry::new(
            LABEL,
            below | origin,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            &self.level,
        )
    }

    fn open_one(
        &self,
        volume: &Volume,
        id: FileId,
        is_root: bool,
        is_folder: bool,
        above: Option<&Rights>,
        walk: &mut Walk,
    ) -> Result<Rights> {
        let (file, owns) = volume.open_rights(id)?;
        let rights = Rights::of(&file)?;
        let Some(access) = rights.access.as_deref() else {
            return Err(Error::other(
                "it has no list of permissions, so any program can already change it",
            ));
        };
        let lowers = self
            .integrity
            .is_some_and(|integrity| !rights.is_lowered(integrity, is_folder));
        let marked_rights = rights.with_inheritance_marked(above, is_folder, is_root);
        let signature = if marked_rights.is_some() || was_not_marked(access) {
            OURS_WHERE_INHERITANCE_WAS_NOT_MARKED
        } else {
            OURS
        };
        let base = marked_rights.as_ref().unwrap_or(&rights);
        let mut opened = self.opened(
            base,
            base.access.as_deref().unwrap_or_default(),
            signature,
            is_root,
            is_folder,
            lowers && !owns,
        );
        let has_a_label_to_keep = match &rights.label {
            None => lowers && above.is_some_and(|above| above.gives_a_label(is_folder)),
            Some(before) => {
                lowers || (walk.is_first && before.level() == PANE_INTEGRITY && !rights.has_marks())
            }
        };
        if has_a_label_to_keep && !opened.iter().any(|entry| entry.label_before().is_some()) {
            let allowances = opened
                .iter()
                .position(|entry| !EVERY_DENIAL.contains(&entry.kind()))
                .unwrap_or(opened.len());
            opened.insert(
                allowances,
                Entry::remembering(rights.label.as_ref(), &self.user),
            );
        }
        if opened != access {
            base.give(&file, &opened)?;
        }
        if is_folder && walk.refusal == Refusal::FilterAndEntry && !rights.passes_on_our_filter() {
            let origin = if is_root { 0 } else { INHERITED_ACE as u8 };
            let mut filters = rights.filters_of_others();
            filters.push(Entry::our_filter(origin, &self.everyone));
            let set = if rights.filters.is_none() {
                Err(Error::from(ErrorKind::Unsupported))
            } else {
                set_filters(&file, &filters)
            };
            match set {
                Err(error) if is_root && is_not_supported(&error) => {
                    walk.refusal = Refusal::EntryAlone;
                }
                set => set?,
            }
            if is_root && !Rights::of(&file)?.passes_on_our_filter() {
                walk.refusal = Refusal::EntryAlone;
            }
        }
        if !lowers {
            return Ok(rights);
        }
        let file = if owns {
            file
        } else {
            volume.open(id, READ_CONTROL | WRITE_OWNER)?
        };
        label(&file, Some(&self.lowered(is_folder, is_root)))?;
        Ok(rights)
    }

    pub(super) fn open_tree(&self, folder: &Folder, above: Option<&Rights>) -> Result<Opened> {
        let Folder { volume, id, rights } = folder;
        let mut walk = Walk {
            is_first: !rights.has_marks(),
            refusal: Refusal::FilterAndEntry,
        };
        let mut files = vec![*id];
        let rights = self.open_one(volume, *id, true, true, above, &mut walk)?;
        let mut folders = vec![(*id, Some(rights))];
        while let Some((folder, above)) = folders.pop() {
            for child in volume.children(folder).unwrap_or_default() {
                let rights = self
                    .open_one(
                        volume,
                        child.id,
                        false,
                        child.is_folder,
                        above.as_ref(),
                        &mut walk,
                    )
                    .inspect_err(|error| {
                        log::debug!("paneflow-host: a file stays closed to the sandbox: {error}");
                    })
                    .ok();
                files.push(child.id);
                if child.is_listed {
                    folders.push((child.id, rights));
                }
            }
        }
        Ok(Opened {
            files,
            refusal: walk.refusal,
        })
    }

    fn closed(&self, access: &[Entry], keep_the_rest: bool, is_unfinished: bool) -> Vec<Entry> {
        access
            .iter()
            .filter(|entry| {
                let is_shared = self.is_our_refusal(entry) || self.is_our_ownership(entry);
                !(entry.names_a(OF_A_PANE)
                    || (entry.sid() == self.sid && !is_unfinished)
                    || (is_shared
                        && !keep_the_rest
                        && !(is_unfinished && entry.label_before().is_some())))
            })
            .cloned()
            .map(|mut entry| {
                if entry.sid() == self.sid {
                    entry.0[1] &= !EVERYTHING_BELOW;
                }
                entry
            })
            .collect()
    }

    fn close_one(
        &self,
        volume: &Volume,
        id: FileId,
        is_in_the_tree: bool,
        is_unfinished: bool,
        label_from_above: Option<&Entry>,
    ) -> Result<Option<Closed>> {
        let (file, owns) = volume.open_rights(id)?;
        let rights = Rights::of(&file)?;
        if !is_in_the_tree && !self.has_opened(&rights) && !rights.keeps_our_filter() {
            return Ok(None);
        }
        let access = rights.access.clone().unwrap_or_default();
        let is_open_elsewhere = access.iter().any(|entry| {
            entry.sid() != self.sid && entry.names_a(OF_A_FOLDER) && entry.is_signed()
        });
        let label_before = access
            .iter()
            .find_map(Entry::label_before)
            .unwrap_or_else(|| label_from_above.cloned());
        let label_before = label_before.as_ref();
        let is_lowered = rights
            .label
            .as_ref()
            .is_some_and(|label| label.level() == PANE_INTEGRITY);
        if !is_open_elsewhere && is_lowered && rights.label.as_ref() != label_before {
            if owns {
                label(&file, label_before)?;
            } else {
                let mut with_ownership = access.clone();
                with_ownership.insert(
                    0,
                    Entry::signed(ALLOWED_IF, 0, WRITE_OWNER, &self.user, OURS),
                );
                rights.give(&file, &with_ownership)?;
                volume
                    .open(id, READ_CONTROL | WRITE_OWNER)
                    .and_then(|file| label(&file, label_before))?;
            }
        }
        if !is_open_elsewhere && rights.keeps_our_filter() {
            let mut filters = rights.filters_of_others();
            if is_unfinished {
                filters.push(Entry::our_filter_on_one_folder(&self.everyone));
            }
            set_filters(&file, &filters)?;
        }
        let mut closed = self.closed(&access, is_open_elsewhere, is_unfinished);
        if !is_open_elsewhere && self.was_made_with_nothing_to_inherit(&access) {
            closed.splice(0..0, self.default_access.iter().cloned());
        }
        let mut rights = rights;
        if !is_open_elsewhere && was_not_marked(&access) {
            rights.control &= !SE_DACL_AUTO_INHERITED;
            for entry in &mut closed {
                entry.0[1] &= !(INHERITED_ACE as u8);
            }
        }
        if rights.access.is_some() && (closed != access || !owns) {
            rights.give(&file, &closed)?;
        }
        Ok(Some(Closed {
            label: if is_lowered {
                label_before.cloned()
            } else {
                rights.label
            },
        }))
    }

    pub(super) fn close(
        &self,
        volume: &Volume,
        root: Option<FileId>,
        files: &[FileId],
    ) -> Vec<FileId> {
        let mut left = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in root.iter().chain(files).copied() {
            let mut waiting = vec![Waiting {
                id,
                is_start: true,
                may_list: true,
                label: None,
            }];
            let mut unfinished = Vec::new();
            while let Some(Waiting {
                id,
                is_start,
                may_list,
                label,
            }) = waiting.pop()
            {
                if !seen.insert(id) {
                    continue;
                }
                #[cfg(test)]
                close_step();
                let outcome = self.close_one(volume, id, !is_start, is_start, label.as_ref());
                let above = match outcome {
                    Err(error) if is_gone(&error) => continue,
                    Err(error) => {
                        log::debug!("paneflow-host: a file keeps the rights of a sandbox: {error}");
                        left.push(id);
                        if is_start {
                            continue;
                        }
                        label
                    }
                    Ok(None) => continue,
                    Ok(Some(closed)) => {
                        if is_start {
                            unfinished.push(id);
                        }
                        closed.label
                    }
                };
                if may_list {
                    match volume.children(id) {
                        Ok(children) => waiting.extend(children.into_iter().map(|child| {
                            Waiting {
                                id: child.id,
                                is_start: false,
                                may_list: child.is_listed,
                                label: above
                                    .as_ref()
                                    .and_then(|label| label.passed_down(child.is_folder)),
                            }
                        })),
                        Err(error) if is_gone(&error) || is_no_folder(&error) => {}
                        Err(error) if error.kind() == ErrorKind::PermissionDenied => {}
                        Err(_) => left.push(id),
                    }
                }
            }
            for id in unfinished {
                #[cfg(test)]
                close_step();
                match self.close_one(volume, id, false, false, None) {
                    Err(error) if !is_gone(&error) => left.push(id),
                    _ => {}
                }
            }
        }
        left
    }
}

pub(super) fn is_gone(error: &Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_DELETE_PENDING, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER,
    };
    matches!(
        error.raw_os_error().map(i32::cast_unsigned),
        Some(ERROR_FILE_NOT_FOUND | ERROR_INVALID_PARAMETER | ERROR_DELETE_PENDING)
    )
}

fn is_no_folder(error: &Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_DIRECTORY;
    error.raw_os_error() == Some(ERROR_DIRECTORY as i32) || error.kind() == ErrorKind::NotADirectory
}

#[cfg(test)]
pub(super) fn rights_at(path: &Path) -> Rights {
    Rights::of(&open_folder(path, READ_CONTROL).unwrap()).unwrap()
}

#[cfg(test)]
pub(super) fn describe(path: &Path, text: &str) {
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    let labels = text.starts_with("S:");
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    let file = open_folder(path, READ_CONTROL | WRITE_DAC | WRITE_OWNER).unwrap();
    unsafe {
        done(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ))
        .unwrap();
        done(SetKernelObjectSecurity(
            file.as_raw_handle(),
            if labels {
                LABEL_SECURITY_INFORMATION
            } else {
                DACL_SECURITY_INFORMATION
            },
            descriptor,
        ))
        .unwrap();
        windows_sys::Win32::Foundation::LocalFree(descriptor);
    }
}

#[cfg(test)]
impl Rights {
    pub(super) fn level(&self) -> Option<u32> {
        self.label.as_ref().map(Entry::level)
    }

    pub(super) fn show_that_a_pane_was_open(&self) -> bool {
        self.has_marks() || self.level() == Some(PANE_INTEGRITY)
    }

    pub(super) fn without_inheritance_marks(mut self) -> Self {
        self.control &= !SE_DACL_AUTO_INHERITED;
        let mut access: Vec<Entry> = Vec::new();
        for mut entry in self.access.into_iter().flatten() {
            entry.0[1] &= !(INHERITED_ACE as u8);
            if !access.contains(&entry) {
                access.push(entry);
            }
        }
        self.access = Some(access);
        self
    }

    pub(super) fn in_any_order(mut self) -> Self {
        if let Some(access) = &mut self.access {
            access.sort_by(|one, other| one.0.cmp(&other.0));
        }
        self
    }
}

#[cfg(test)]
pub(super) mod seams {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static REFUSED: Cell<Option<(Request, u32)>> = const { Cell::new(None) };
        static STEPS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    pub(in super::super) fn refuse(refused: Option<(Request, u32)>) {
        REFUSED.set(refused);
    }

    pub(super) fn answer_of_a_disk(request: Request) -> Result<()> {
        match REFUSED.get() {
            Some((refused, code)) if refused == request => {
                Err(Error::from_raw_os_error(code.cast_signed()))
            }
            _ => Ok(()),
        }
    }

    pub(in super::super) fn cut_the_closing_after(steps: Option<usize>) {
        STEPS_LEFT.set(steps);
    }

    pub(super) fn close_step() {
        let left = STEPS_LEFT.get();
        assert_ne!(left, Some(0), "the server is killed here");
        STEPS_LEFT.set(left.map(|left| left - 1));
    }
}
