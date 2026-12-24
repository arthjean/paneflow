#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathStyle {
    Unix,
    Windows,
}

pub const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

impl PathStyle {
    pub fn same_variable(self, left: &str, right: &str) -> bool {
        match self {
            Self::Unix => left == right,
            Self::Windows => left.eq_ignore_ascii_case(right),
        }
    }

    pub const fn host() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }

    pub fn is_absolute(self, path: &str) -> bool {
        match self {
            Self::Unix => path.starts_with('/'),
            Self::Windows => {
                let bytes = path.as_bytes();
                let drive = bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && is_windows_separator(bytes[2]);
                let unc = bytes.len() >= 3
                    && is_windows_separator(bytes[0])
                    && is_windows_separator(bytes[1])
                    && !is_windows_separator(bytes[2]);
                drive || unc
            }
        }
    }

    pub fn is_relative(self, path: &str) -> bool {
        let rooted = match self {
            Self::Unix => path.starts_with('/'),
            Self::Windows => {
                path.starts_with(['/', '\\']) || has_drive_letter(path) || self.is_absolute(path)
            }
        };
        !path.is_empty() && !rooted
    }

    pub fn has_drive(self, path: &str) -> bool {
        self == Self::Windows && has_drive_letter(path)
    }

    pub fn is_bare_name(self, program: &str) -> bool {
        !program.is_empty()
            && !program.starts_with('-')
            && !program.contains('/')
            && !program.contains('\\')
            && !has_drive_letter(program)
    }

    pub const fn separator(self) -> char {
        match self {
            Self::Unix => '/',
            Self::Windows => '\\',
        }
    }

    pub const fn path_list_separator(self) -> char {
        match self {
            Self::Unix => ':',
            Self::Windows => ';',
        }
    }

    pub fn normalize(self, path: &str) -> String {
        let mut normalized = match self {
            Self::Unix => path.to_owned(),
            Self::Windows => path.replace('/', "\\").to_ascii_lowercase(),
        };
        let separator = self.separator();
        while normalized.len() > 1 && normalized.ends_with(separator) {
            if self == Self::Windows && normalized.len() == 3 && normalized.as_bytes()[1] == b':' {
                break;
            }
            normalized.pop();
        }
        normalized
    }

    pub fn same_path(self, left: &str, right: &str) -> bool {
        self.normalize(left) == self.normalize(right)
    }

    pub fn is_inside(self, dir: &str, path: &str) -> bool {
        let dir = self.normalize(dir);
        let path = self.normalize(path);
        let separator = self.separator();
        let prefix = if dir.ends_with(separator) {
            dir
        } else {
            format!("{dir}{separator}")
        };
        path.len() > prefix.len() && path.starts_with(&prefix)
    }

    pub fn is_at_or_inside(self, dir: &str, path: &str) -> bool {
        self.same_path(dir, path) || self.is_inside(dir, path)
    }

    pub fn has_parent_component(self, path: &str) -> bool {
        path.split(|char| char == '/' || (self == Self::Windows && char == '\\'))
            .any(|component| component == "..")
    }

    pub fn join(self, dir: &str, relative: &str) -> String {
        let separator = self.separator();
        let trimmed =
            dir.trim_end_matches(|char| char == '/' || (self == Self::Windows && char == '\\'));
        format!("{trimmed}{separator}{relative}")
    }

    pub fn file_name(self, path: &str) -> &str {
        let cut = path
            .rfind(|char| char == '/' || (self == Self::Windows && (char == '\\' || char == ':')));
        cut.map_or(path, |index| &path[index + 1..])
    }

    pub fn program_name<'a>(self, file_name: &'a str, pathext: Option<&str>) -> &'a str {
        if self == Self::Unix {
            return file_name;
        }
        let extensions = pathext.unwrap_or(DEFAULT_PATHEXT);
        for extension in extensions
            .split(';')
            .filter(|extension| !extension.is_empty())
        {
            let cut = file_name.len().saturating_sub(extension.len());
            if cut > 0
                && let (Some(stem), Some(tail)) = (file_name.get(..cut), file_name.get(cut..))
                && tail.eq_ignore_ascii_case(extension)
            {
                return stem;
            }
        }
        file_name
    }

    pub fn same_name(self, left: &str, right: &str) -> bool {
        match self {
            Self::Unix => left == right,
            Self::Windows => left.eq_ignore_ascii_case(right),
        }
    }

    pub fn expand_home(self, path: &str, home: Option<&str>) -> Option<String> {
        if path == "~" {
            return home.map(str::to_owned);
        }
        let rest = path.strip_prefix("~/").or_else(|| {
            (self == Self::Windows)
                .then(|| path.strip_prefix("~\\"))
                .flatten()
        });
        match rest {
            Some(rest) => home.map(|home| self.join(home, rest)),
            None => Some(path.to_owned()),
        }
    }
}

fn is_windows_separator(byte: u8) -> bool {
    byte == b'\\' || byte == b'/'
}

fn has_drive_letter(program: &str) -> bool {
    let bytes = program.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}
