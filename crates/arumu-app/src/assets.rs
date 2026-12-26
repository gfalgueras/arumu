//! Icons: the component bundle, plus the Lucide icons the Electron app drew that it lacks.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

gpui_kit_assets::icon_assets!(
    Extra,
    [
        Server,
        Pin,
        PinOff,
        Database,
        Table,
        X,
        Pencil,
        Upload,
        Download,
        ChevronsLeft,
        ChevronsRight,
        RotateCcwClock,
        Bookmark,
        Zap,
        Key,
        Copy,
        CircleAlert,
        Eye,
        Cog,
        SquareFunction,
        CalendarClock,
        WandSparkles,
        TextWrap,
        Timer,
        Pilcrow,
        FolderOpen,
        Save,
        Columns3,
        ChevronUp
    ]
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = Extra.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(Extra.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource as _;

    /// An icon that is not embedded is drawn as nothing, so every one the app uses must load.
    #[test]
    fn every_icon_in_use_is_embedded() {
        for name in [
            "server",
            "pin",
            "pin-off",
            "database",
            "table",
            "x",
            "pencil",
            "upload",
            "download",
            "chevrons-left",
            "chevrons-right",
            "rotate-ccw-clock",
            "bookmark",
            "zap",
            "key",
            "copy",
            "circle-alert",
            "eye",
            "cog",
            "square-function",
            "calendar-clock",
            "wand-sparkles",
            "text-wrap",
            "timer",
            "pilcrow",
            "folder-open",
            "save",
            "columns-3",
            "chevron-up",
            "plus",
            "refresh-cw",
            "settings",
            "check",
            "chevron-down",
            "chevron-right",
            "chevron-left",
            "arrow-up",
            "arrow-down",
            "play",
            "file-text",
        ] {
            let path = format!("icons/{name}.svg");
            let icon = super::Assets.load(&path).unwrap();
            assert!(icon.is_some(), "{path} is not embedded");
        }
    }
}
