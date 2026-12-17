//! Resolve direct grants through the host's role inheritance graph.
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Inheritance = BTreeMap<String, BTreeSet<String>>;

pub(super) fn defaults() -> Inheritance {
    BTreeMap::from([
        ("dev".into(), BTreeSet::from(["superadmin".into()])),
        ("superadmin".into(), BTreeSet::from(["admin".into()])),
        ("admin".into(), BTreeSet::from(["limitedadmin".into()])),
    ])
}

pub(super) fn expand(graph: &Inheritance, mut roles: BTreeSet<String>) -> BTreeSet<String> {
    let mut pending: Vec<_> = roles.iter().filter_map(|role| graph.get(role)).collect();
    while let Some(inherited) = pending.pop() {
        for role in inherited {
            if roles.insert(role.clone()) {
                pending.extend(graph.get(role));
            }
        }
    }
    roles
}

pub(super) fn host_roles(graph: &Inheritance) -> BTreeSet<String> {
    expand(graph, BTreeSet::from(["dev".into()]))
}

pub(super) fn host_has_role(role: &str) -> bool {
    static HOST: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(|| host_roles(&defaults()));
    HOST.contains(&role.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_inherits_the_default_admin_chain() {
        let roles = host_roles(&defaults());
        assert_eq!(roles, BTreeSet::from(["dev", "superadmin", "admin", "limitedadmin"].map(String::from)));
    }

    #[test]
    fn cycles_do_not_hide_other_grants() {
        let graph = BTreeMap::from([
            ("dev".into(), BTreeSet::from(["owner".into()])),
            ("owner".into(), BTreeSet::from(["dev".into(), "referee".into()])),
        ]);
        assert_eq!(host_roles(&graph), BTreeSet::from(["dev".into(), "owner".into(), "referee".into()]));
    }

    #[test]
    fn empty_graph_keeps_only_the_direct_grant() {
        assert_eq!(host_roles(&Inheritance::new()), BTreeSet::from(["dev".into()]));
    }
}
