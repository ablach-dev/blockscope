use super::Progress;
use std::{collections::BTreeMap, io::ErrorKind, path::PathBuf, sync::Arc};

pub(crate) const LIMIT: usize = 12;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Reason {
    AccessDenied,
    Disappeared,
    ReadError,
    InvalidName,
    ReparsePoint,
}

impl From<ErrorKind> for Reason {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::PermissionDenied => Self::AccessDenied,
            ErrorKind::NotFound => Self::Disappeared,
            _ => Self::ReadError,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Sample {
    pub path: Arc<str>,
    pub containing_folder: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Group {
    pub count: usize,
    pub samples: Vec<Sample>,
}

#[derive(Clone, Default)]
pub(crate) struct Counts(pub BTreeMap<Reason, Group>);

impl Counts {
    pub fn total(&self) -> usize {
        self.0.values().map(|group| group.count).sum()
    }
}

impl Progress {
    pub(super) fn skip(
        &self,
        reason: Reason,
        containing_folder: bool,
        path: impl FnOnce() -> PathBuf,
    ) {
        let mut idx = self.index.lock().unwrap();
        let group = idx.skipped.0.entry(reason).or_default();
        group.count += 1;
        if group.samples.len() < LIMIT {
            group.samples.push(Sample {
                path: Arc::from(path().to_string_lossy().as_ref()),
                containing_folder,
            });
        }
    }

    pub(crate) fn skipped(&self) -> Counts {
        self.index.lock().unwrap().skipped.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_limit_is_per_reason_and_does_not_cap_footer_total() {
        let progress = Progress::default();
        for i in 0..LIMIT {
            progress.skip(Reason::ReparsePoint, false, || {
                format!(r"C:\links\{i}").into()
            });
        }
        progress.skip(Reason::ReparsePoint, false, || {
            panic!("sample limit reached")
        });
        progress.skip(ErrorKind::PermissionDenied.into(), false, || {
            r"C:\private".into()
        });
        progress.skip(ErrorKind::NotFound.into(), false, || r"C:\gone".into());
        progress.skip(ErrorKind::Other.into(), true, || r"C:\folder".into());
        let counts = progress.skipped();
        let links = &counts.0[&Reason::ReparsePoint];
        assert_eq!(links.count, LIMIT + 1);
        assert_eq!(links.samples.len(), LIMIT);
        assert_eq!(
            &*counts.0[&Reason::AccessDenied].samples[0].path,
            r"C:\private"
        );
        assert_eq!(counts.0[&Reason::Disappeared].count, 1);
        assert!(counts.0[&Reason::ReadError].samples[0].containing_folder);
        assert_eq!(progress.snapshot(0, true, 0, 1)["skipped"], LIMIT + 4);
    }
}
