//! The app's pages, in the order and groups of `apps/desktop/src/app/components/AppNav.tsx`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Main,
    Gestures,
    Recipes,
    Watch,
    Headphone,
    Drone,
    Recorder,
    Datasets,
    Duplicates,
    Labelling,
    Labels,
    GestureLibrary,
    ModelLab,
    Settings,
}

impl Page {
    pub fn label(self) -> &'static str {
        match self {
            Page::Main => "Overview",
            Page::Gestures => "Gestures",
            Page::Recipes => "Recipes",
            Page::Watch => "Watch",
            Page::Headphone => "Headphones",
            Page::Drone => "Drone",
            Page::Recorder => "Recorder",
            Page::Datasets => "Recordings",
            Page::Duplicates => "Duplicates",
            Page::Labelling => "Labelling",
            Page::Labels => "Labels",
            Page::GestureLibrary => "Gesture library",
            Page::ModelLab => "Model Lab",
            Page::Settings => "Settings",
        }
    }

    /// The element id of its sidebar entry.
    pub fn id(self) -> &'static str {
        match self {
            Page::Main => "nav-main",
            Page::Gestures => "nav-gestures",
            Page::Recipes => "nav-recipes",
            Page::Watch => "nav-watch",
            Page::Headphone => "nav-headphone",
            Page::Drone => "nav-drone",
            Page::Recorder => "nav-recorder",
            Page::Datasets => "nav-datasets",
            Page::Duplicates => "nav-duplicates",
            Page::Labelling => "nav-labelling",
            Page::Labels => "nav-labels",
            Page::GestureLibrary => "nav-gesture-library",
            Page::ModelLab => "nav-model-lab",
            Page::Settings => "nav-settings",
        }
    }

    /// Whether it is one of the pages for making a model, which fold away together.
    pub fn is_lab(self) -> bool {
        GROUPS
            .iter()
            .any(|group| group.lab && group.pages.contains(&self))
    }
}

pub struct Group {
    pub title: &'static str,
    pub pages: &'static [Page],
    pub lab: bool,
}

/// What is used every day first, then the devices, then the pages for making a model.
pub const GROUPS: &[Group] = &[
    Group {
        title: "Use",
        pages: &[Page::Gestures, Page::Recipes],
        lab: false,
    },
    Group {
        title: "Devices",
        pages: &[Page::Watch, Page::Headphone, Page::Drone],
        lab: false,
    },
    Group {
        title: "Record",
        pages: &[Page::Recorder, Page::Datasets, Page::Duplicates],
        lab: true,
    },
    Group {
        title: "Label",
        pages: &[Page::Labelling, Page::Labels, Page::GestureLibrary],
        lab: true,
    },
    Group {
        title: "Train",
        pages: &[Page::ModelLab],
        lab: true,
    },
];

/// Display order: Overview, the groups, Settings.
pub fn order() -> Vec<Page> {
    std::iter::once(Page::Main)
        .chain(GROUPS.iter().flat_map(|group| group.pages.iter().copied()))
        .chain(std::iter::once(Page::Settings))
        .collect()
}

/// Cmd/Ctrl+1..9, in the order of the daily work (record, label, train) and then of use; Settings is Cmd/Ctrl+,.
pub const SHORTCUT_PAGES: [Page; 9] = [
    Page::Main,
    Page::Recorder,
    Page::Labelling,
    Page::ModelLab,
    Page::Datasets,
    Page::Gestures,
    Page::Recipes,
    Page::Watch,
    Page::Headphone,
];

pub fn shortcut_for(page: Page) -> Option<String> {
    let modifier = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    if page == Page::Settings {
        return Some(format!("{modifier},"));
    }
    let index = SHORTCUT_PAGES.iter().position(|p| *p == page)?;
    Some(format!("{modifier}{}", index + 1))
}

/// The page a Cmd/Ctrl + `key` goes to.
pub fn page_for_key(key: &str) -> Option<Page> {
    if key == "," {
        return Some(Page::Settings);
    }
    let digit: usize = key.parse().ok()?;
    (1..=9).contains(&digit).then(|| SHORTCUT_PAGES[digit - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_shortcuts_match_the_react_nav() {
        let labels: Vec<_> = order().into_iter().map(Page::label).collect();
        assert_eq!(
            labels,
            [
                "Overview",
                "Gestures",
                "Recipes",
                "Watch",
                "Headphones",
                "Drone",
                "Recorder",
                "Recordings",
                "Duplicates",
                "Labelling",
                "Labels",
                "Gesture library",
                "Model Lab",
                "Settings"
            ]
        );
        assert_eq!(page_for_key("2"), Some(Page::Recorder));
        assert_eq!(page_for_key(","), Some(Page::Settings));
        assert_eq!(page_for_key("0"), None);
        assert!(Page::ModelLab.is_lab() && !Page::Watch.is_lab());
    }
}
