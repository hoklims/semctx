use super::{Directory, WindowsStatusRoot, directory_id};
use crate::capture::{Blob, require};
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
};

const HEAD: &str = "03eb2100fc59b8f6e57c7e8f205a19a0634a3708";
const BLOBS: [(&str, &str); 8] = [
    (".gitignore", "9d28a1f520730616b25f2110e455ab0ab8a52b19"),
    (".npmignore", "c2658d7d1b31848c3b71960543cb0368e56cd4c7"),
    ("LICENSE", "6cd1ec0c2701c267f2d204fdcdf18e67e3381b4d"),
    ("README.md", "7eb5e8d18fdf45edb56d4d22f97679c9e5750a56"),
    (
        "package-lock.json",
        "2ca76130151d51e38f9ae5e06f2681548bc18e77",
    ),
    ("package.json", "434efdc4a4356f243aa728cb171561e3419c7247"),
    ("src/index.ts", "18371b5d6f37cfebdc875ef6c05bbf69d16a6afe"),
    ("tsconfig.json", "d18184ce239a061db1088fa37bc8357492d995af"),
];

type FileIdentity = (u64, [u8; 16]);

pub(crate) struct PinnedPackage {
    anchor: WindowsStatusRoot,
    git: Directory,
    src: Directory,
    files: Vec<File>,
}

impl PinnedPackage {
    pub(crate) fn open(root: &Path) -> io::Result<Self> {
        let retained = Self::open_handles(root)?;
        retained.identities()?;
        Ok(retained)
    }

    fn open_handles(root: &Path) -> io::Result<Self> {
        let anchor = WindowsStatusRoot::open(root)?;
        let git = anchor._root.child(".git")?;
        let src = anchor._root.child("src")?;
        require_names(
            &anchor._root,
            &[
                ".git",
                ".gitignore",
                ".npmignore",
                ".semctx",
                "LICENSE",
                "README.md",
                "package-lock.json",
                "package.json",
                "src",
                "tsconfig.json",
            ],
        )?;
        require_names(&src, &["index.ts"])?;
        require_names(&anchor._workspace, &["config.json"])?;

        let files = BLOBS
            .into_iter()
            .map(|(path, _)| match path.strip_prefix("src/") {
                Some(name) => src.read_file(name),
                None => anchor._root.read_file(path),
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            anchor,
            git,
            src,
            files,
        })
    }

    pub(crate) fn root(&self) -> &Path {
        self.anchor.path()
    }

    pub(crate) fn revalidate(&self) -> io::Result<()> {
        let current = Self::open_handles(self.root())?;
        require(
            self.identities()? == current.identities()?,
            "pinned TypeScript package identity changed",
        )
    }

    fn identities(&self) -> io::Result<Vec<FileIdentity>> {
        [
            &self.anchor._root._directory,
            &self.anchor._workspace._directory,
            &self.git._directory,
            &self.src._directory,
        ]
        .into_iter()
        .map(directory_id)
        .chain(
            std::iter::once(&self.anchor._configuration)
                .chain(&self.files)
                .map(regular_file_id),
        )
        .collect()
    }
}

fn require_names(directory: &Directory, expected: &[&str]) -> io::Result<()> {
    let mut names = directory
        .entries()?
        .take(expected.len() + 1)
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    require(
        names == expected,
        "pinned TypeScript package physical inventory differs",
    )
}

fn regular_file_id(file: &File) -> io::Result<FileIdentity> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(io::Error::last_os_error());
    }
    require(
        information.nNumberOfLinks == 1,
        "pinned TypeScript package file must have one link",
    )?;
    directory_id(file)
}

pub(in crate::capture) fn require_git_inventory(
    head: &str,
    tracked: &BTreeMap<String, Blob>,
) -> io::Result<()> {
    require(
        head == HEAD
            && tracked.len() == BLOBS.len()
            && BLOBS.iter().all(|(path, oid)| {
                tracked
                    .get(*path)
                    .is_some_and(|blob| blob.mode == "100644" && blob.oid == *oid)
            }),
        "pinned TypeScript package Git inventory differs",
    )
}
