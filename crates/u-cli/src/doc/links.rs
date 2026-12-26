//! Resolve names in the declaring package before consulting the standard
//! library. A local type shadows the whole type, including missing methods.
//! Keep this lookup in sync with tools/doc-ui/src/model.ts.
use super::{Item, Reference};
use std::collections::HashMap;

type Items<'a> = HashMap<&'a str, &'a Item>;

pub(super) struct Targets<'a> {
    // An empty project still needs its own namespace.
    local: Option<Items<'a>>,
    library: Items<'a>,
}

fn index(reference: &Reference) -> Items<'_> {
    let mut index = HashMap::new();
    for item in &reference.items {
        index.insert(item.id.as_str(), item);
        for alias in &item.alternate_names {
            index.insert(alias.as_str(), item);
        }
    }
    index
}

fn scoped<'a>(items: &Items<'a>, context: &str, name: &str) -> Option<&'a Item> {
    if let Some(item) = items.get(name) {
        return Some(item);
    }
    let mut scope = context;
    while !scope.is_empty() {
        if let Some(item) = items.get(format!("{scope}.{name}").as_str()) {
            return Some(item);
        }
        scope = scope.rsplit_once('.').map_or("", |(parent, _)| parent);
    }
    None
}

impl<'a> Targets<'a> {
    pub fn new(reference: &'a Reference) -> Self {
        let local = reference.library.as_ref().map(|_| index(reference));
        let library = index(reference.library.as_deref().unwrap_or(reference));
        Self { local, library }
    }

    pub fn primary(&self, id: &str) -> Option<&'a Item> {
        self.local
            .as_ref()
            .unwrap_or(&self.library)
            .get(id)
            .copied()
    }

    pub fn resolve(&self, context: &str, text: &str) -> Option<&'a Item> {
        if text.contains("::") {
            return self.resolve(context, &text.replace("::", "."));
        }
        let name = text.strip_suffix("()").unwrap_or(text);
        if let Some(local) = &self.local {
            if let Some(item) = scoped(local, context, name) {
                return Some(item);
            }
            if let Some((head, _)) = name.split_once('.')
                && scoped(local, context, head).is_some()
            {
                return None;
            }
        }
        if name != text
            && let Some(item) = self.library.get(format!("prelude.{name}").as_str())
        {
            return Some(item);
        }
        let scope = if self.local.is_some() { "" } else { context };
        if let Some(item) = scoped(&self.library, scope, name) {
            return Some(item);
        }
        let target = match name {
            "Some" | "None" => format!("Option.{name}"),
            "Ok" | "Err" => format!("Result.{name}"),
            _ => {
                let item = self.library.get(name.strip_prefix("prelude.")?)?;
                return (item.group == "Prelude").then_some(*item);
            }
        };
        self.library.get(target.as_str()).copied()
    }

    // Markdown also permits an unambiguous short name within this package.
    pub fn markdown(&self, context: &str, name: &str) -> Option<&'a Item> {
        if name.is_empty() {
            return self.primary(context);
        }
        self.resolve(context, name).or_else(|| {
            let mut matches = self
                .local
                .as_ref()
                .unwrap_or(&self.library)
                .iter()
                .filter(|(id, _)| id.rsplit('.').next() == Some(name))
                .map(|(_, &item)| item);
            let item = matches.next()?;
            matches.all(|other| item.id == other.id).then_some(item)
        })
    }

    fn namespace(&self, item: &Item) -> &Items<'a> {
        self.local
            .as_ref()
            .filter(|local| local.contains_key(item.id.as_str()))
            .unwrap_or(&self.library)
    }

    pub fn member(&self, item: &Item, kind: &str, name: &str) -> Option<&'a Item> {
        let child = self
            .namespace(item)
            .get(format!("{}.{name}", item.id).as_str())?;
        (child.kind == kind).then_some(*child)
    }

    pub fn has_children(&self, item: &Item) -> bool {
        self.namespace(item).keys().any(|id| {
            id.rsplit_once('.')
                .is_some_and(|(owner, _)| owner == item.id)
        })
    }
}
