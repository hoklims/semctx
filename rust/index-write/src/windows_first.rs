use std::error::Error;
use std::fs::{File, OpenOptions, symlink_metadata};
use std::io::{self, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileIdInfo, FileRenameInfoEx, GetFileInformationByHandleEx, SetFileInformationByHandle,
};

use super::{IndexGeneration, IndexSnapshot, change_index_generation_if, checkpointed_first_index};

pub struct FirstIndexWorkspace {
    root: PathBuf,
    workspace: PathBuf,
    _initial_root: File,
    _directories: Vec<File>,
}

impl FirstIndexWorkspace {
    pub fn from_current_dir() -> io::Result<Self> {
        Self::from_root(Path::new("."))
    }

    pub fn from_root(root: &Path) -> io::Result<Self> {
        if !ordinary_components(root) || root.has_root() && !root.is_absolute() {
            return Err(ordinary_path_error());
        }
        let initial_root = open_directory(root)?;
        let root = std::path::absolute(root)?;
        if !ordinary_components(&root) {
            return Err(ordinary_path_error());
        }
        let workspace = root.join(".semctx");
        let ancestors: Vec<_> = workspace.ancestors().collect();
        let directories = ancestors
            .into_iter()
            .rev()
            .map(open_directory)
            .collect::<io::Result<Vec<_>>>()?;
        let named_root = directories
            .iter()
            .rev()
            .nth(1)
            .ok_or_else(ordinary_path_error)?;
        if file_id(&initial_root)? != file_id(named_root)? {
            return Err(ordinary_path_error());
        }
        Ok(Self {
            root,
            workspace,
            _initial_root: initial_root,
            _directories: directories,
        })
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    pub fn replace_existing_if(
        &self,
        expected: &IndexGeneration,
        snapshot: &IndexSnapshot,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.change_existing_if(expected, Some(snapshot), validate)
    }

    pub fn mark_qualified_build_incomplete_if(
        &self,
        expected: &IndexGeneration,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.change_existing_if(expected, None, validate)
    }

    fn change_existing_if(
        &self,
        expected: &IndexGeneration,
        snapshot: Option<&IndexSnapshot>,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let destination = self.workspace.join("semctx.db");
        let anchor = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&destination)?;
        let metadata = anchor.metadata()?;
        if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(ordinary_path_error().into());
        }
        change_index_generation_if(&destination, expected, snapshot, validate)
    }

    pub fn publish_first_if(
        &self,
        snapshot: &IndexSnapshot,
        validate: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.publish_if(Some(snapshot), 0, |stage, _| validate(stage))
    }

    pub fn publish_first_with_identity_if(
        &self,
        snapshot: &IndexSnapshot,
        validate: impl FnOnce(&Path, (u64, [u8; 16])) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.publish_if(Some(snapshot), FILE_READ_ATTRIBUTES, |stage, file| {
            validate(stage, file_id(file)?)
        })
    }

    pub fn publish_pristine_if(
        &self,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.publish_if(None, 0, |_, _| validate())
    }

    fn publish_if(
        &self,
        snapshot: Option<&IndexSnapshot>,
        additional_access: u32,
        validate: impl FnOnce(&Path, &File) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        require_absent(&self.workspace)?;
        checkpointed_first_index(snapshot, |bytes| {
            let temporary = tempfile::Builder::new().prefix(".python-index-").make_in(
                &self.workspace,
                |path| {
                    OpenOptions::new()
                        .write(true)
                        .access_mode(GENERIC_WRITE | DELETE | additional_access)
                        .share_mode(FILE_SHARE_READ)
                        .create_new(true)
                        .open(path)
                },
            )?;
            let (mut file, mut stage) = temporary.into_parts();
            let result = (|| {
                file.write_all(bytes)?;
                file.sync_all()?;
                validate(stage.as_ref(), &file)?;
                require_absent(&self.workspace)?;
                rename_first(&file, &self.workspace.join("semctx.db"))?;
                Ok(())
            })();
            drop(file);
            if result.is_ok() {
                stage.disable_cleanup(true);
            } else if let Err(error) = stage.close() {
                eprintln!("semctx: owned Python index staging cleanup failed: {error}");
            }
            result
        })
    }
}

fn ordinary_path_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "index requires an ordinary local path",
    )
}

fn file_id(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut information = FILE_ID_INFO::default();
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut information).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        information.VolumeSerialNumber,
        information.FileId.Identifier,
    ))
}

fn ordinary_components(path: &Path) -> bool {
    path.components().all(|component| match component {
        Component::Prefix(prefix) => {
            path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|name| !name.ends_with(['.', ' ']) && !name.contains([':', '/'])),
        Component::ParentDir => false,
        _ => true,
    })
}

fn open_directory(path: &Path) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(ordinary_path_error());
    }
    Ok(handle)
}

fn require_absent(workspace: &Path) -> io::Result<()> {
    for name in [
        "semctx.db",
        "semctx.db-wal",
        "semctx.db-shm",
        "semctx.db-journal",
    ] {
        match symlink_metadata(workspace.join(name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "first publication requires absent index and sidecars",
                ));
            }
        }
    }
    Ok(())
}

fn rename_first(source: &File, destination: &Path) -> io::Result<()> {
    let path: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    let name_bytes =
        u32::try_from((path.len() - 1) * size_of::<u16>()).map_err(io::Error::other)?;
    let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
    let required = name_offset + path.len() * size_of::<u16>();
    let buffer_bytes = u32::try_from(required).map_err(io::Error::other)?;
    let mut buffer = vec![0usize; required.div_ceil(size_of::<usize>())];
    let storage = buffer.as_mut_ptr().cast::<u8>();
    let info = storage.cast::<FILE_RENAME_INFO>();

    // Win32 FileRenameInfoEx uses a trailing UTF-16 name. A null RootDirectory takes an absolute path.
    let result = unsafe {
        (*info).Anonymous.Flags = 0;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = name_bytes;
        let name = storage.add(name_offset).cast::<u16>();
        std::ptr::copy_nonoverlapping(path.as_ptr(), name, path.len());
        SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            buffer_bytes,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
