use std::collections::{BTreeMap, BTreeSet};

use super::{ApiBaseline, ApiChange, ApiHelpers, ApiItem, Bump, ComponentDrift};

/// An item without its signature: what stays the same when only the signature changes.
type ItemKey = (String, String, String);

impl ApiHelpers {
    /// Components whose items differ between `baseline` and `current`, sorted by folder.
    /// An item is matched by path, kind and name; a different signature is a change.
    pub fn diff(baseline: &ApiBaseline, current: &ApiBaseline) -> Vec<ComponentDrift> {
        let folders: BTreeSet<&String> = baseline
            .components
            .keys()
            .chain(current.components.keys())
            .collect();
        folders
            .into_iter()
            .map(|folder| {
                Self::component_diff(
                    folder,
                    Self::items_of(baseline, folder),
                    Self::items_of(current, folder),
                )
            })
            .filter(|drift| {
                !(drift.added.is_empty() && drift.removed.is_empty() && drift.changed.is_empty())
            })
            .collect()
    }

    fn items_of<'a>(api: &'a ApiBaseline, folder: &str) -> &'a [ApiItem] {
        api.components.get(folder).map_or(&[], Vec::as_slice)
    }

    fn component_diff(folder: &str, before: &[ApiItem], after: &[ApiItem]) -> ComponentDrift {
        let before = Self::by_key(before);
        let after = Self::by_key(after);
        let keys: BTreeSet<&ItemKey> = before.keys().chain(after.keys()).collect();
        let mut drift = ComponentDrift {
            component: folder.to_string(),
            bump: Bump::Minor,
            added: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
            users: Vec::new(),
        };
        let empty = BTreeSet::new();
        for key in keys {
            let old = before.get(key).unwrap_or(&empty);
            let new = after.get(key).unwrap_or(&empty);
            let gone: Vec<&String> = old.difference(new).collect();
            let came: Vec<&String> = new.difference(old).collect();
            let paired = gone.len().min(came.len());
            for (was, now) in gone.iter().zip(&came) {
                drift.changed.push(ApiChange {
                    path: key.0.clone(),
                    kind: key.1.clone(),
                    name: key.2.clone(),
                    before: (*was).clone(),
                    after: (*now).clone(),
                });
            }
            drift
                .removed
                .extend(gone[paired..].iter().map(|s| Self::item(key, s)));
            drift
                .added
                .extend(came[paired..].iter().map(|s| Self::item(key, s)));
        }
        if !drift.removed.is_empty() || !drift.changed.is_empty() {
            drift.bump = Bump::Major;
        }
        drift
    }

    fn by_key(items: &[ApiItem]) -> BTreeMap<ItemKey, BTreeSet<String>> {
        let mut out: BTreeMap<ItemKey, BTreeSet<String>> = BTreeMap::new();
        for item in items {
            out.entry((item.path.clone(), item.kind.clone(), item.name.clone()))
                .or_default()
                .insert(item.signature.clone());
        }
        out
    }

    fn item(key: &ItemKey, signature: &str) -> ApiItem {
        ApiItem {
            path: key.0.clone(),
            kind: key.1.clone(),
            name: key.2.clone(),
            signature: signature.to_string(),
        }
    }
}
