//! Colours of the Electron app that the theme has no slot for: the Tailwind hues it picked
//! by hand, and one colour per family of column types.

use gpui::{App, Hsla, rgb};
use gpui_component::ActiveTheme as _;

fn pick(cx: &App, light: u32, dark: u32) -> Hsla {
    rgb(if cx.theme().mode.is_dark() {
        dark
    } else {
        light
    })
    .into()
}

/// The colour a connection is marked with, as it shows on the sidebar.
pub fn marker(cx: &App, name: &str) -> Option<Hsla> {
    let (light, dark) = match name {
        "red" => (0xdc2626, 0xf87171),
        "orange" => (0xea580c, 0xfb923c),
        "green" => (0x16a34a, 0x4ade80),
        "blue" => (0x2563eb, 0x60a5fa),
        "purple" => (0x9333ea, 0xc084fc),
        _ => return None,
    };
    Some(pick(cx, light, dark))
}

/// `text-emerald-600 dark:text-emerald-400`: the open connection, saved or added.
pub fn emerald(cx: &App) -> Hsla {
    pick(cx, 0x059669, 0x34d399)
}

/// `text-blue-500 dark:text-blue-400`: databases and the selection.
pub fn blue(cx: &App) -> Hsla {
    pick(cx, 0x3b82f6, 0x60a5fa)
}

/// `text-amber-600 dark:text-amber-400`: what differs from the database.
pub fn amber(cx: &App) -> Hsla {
    pick(cx, 0xd97706, 0xfbbf24)
}

/// `text-yellow-600 dark:text-yellow-500`: the key of a primary key.
pub fn gold(cx: &App) -> Hsla {
    pick(cx, 0xca8a04, 0xeab308)
}

/// `text-purple-600 dark:text-purple-400`: generated columns.
pub fn purple(cx: &App) -> Hsla {
    pick(cx, 0x9333ea, 0xc084fc)
}

/// `text-slate-400`: tables in the tree.
pub fn slate(_: &App) -> Hsla {
    rgb(0x94a3b8).into()
}

/// The badge of a statement that changes rows: text and background, as in the Electron log
/// (`bg-amber-100 text-amber-700`, and `dark:bg-amber-900/40 dark:text-amber-400`).
pub fn badge(keyword: &str, cx: &App) -> Option<(Hsla, Hsla)> {
    let (text_light, text_dark, back_light, back_dark) = match keyword {
        "UPDATE" => (0xb45309, 0xfbbf24, 0xfef3c7, 0x78350f),
        "DELETE" => (0xbe123c, 0xfb7185, 0xffe4e6, 0x881337),
        "INSERT" => (0x047857, 0x34d399, 0xd1fae5, 0x064e3b),
        _ => return None,
    };
    let text = pick(cx, text_light, text_dark);
    let back = if cx.theme().mode.is_dark() {
        // Forty per cent over the panel.
        Hsla::from(rgb(back_dark)).opacity(0.4)
    } else {
        rgb(back_light).into()
    };
    Some((text, back))
}

/// The colour of a column type, by family: integers blue, reals amber, text emerald, binary
/// purple, time red, geometry indigo, and slate for what is left. The Electron app took
/// the family from the driver's list of types; this reads it off the name.
pub fn type_color(column_type: &str) -> Hsla {
    let base = column_type
        .split(|c: char| c == '(' || c.is_whitespace())
        .next()
        .unwrap_or("")
        .to_uppercase();
    let hex = match base.as_str() {
        "REAL" | "FLOAT" | "DOUBLE" | "DECIMAL" | "NUMERIC" | "MONEY" | "SMALLMONEY" | "FLOAT4"
        | "FLOAT8" => 0xfbbf24,
        "CHAR" | "VARCHAR" | "NCHAR" | "NVARCHAR" | "TEXT" | "TINYTEXT" | "MEDIUMTEXT"
        | "LONGTEXT" | "NTEXT" | "CLOB" | "CHARACTER" | "VARCHAR2" | "NVARCHAR2" | "NCLOB" => {
            0x34d399
        }
        "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" | "BYTEA"
        | "IMAGE" | "RAW" => 0xc084fc,
        "DATE" | "DATETIME" | "DATETIME2" | "SMALLDATETIME" | "TIMESTAMP" | "TIMESTAMPTZ"
        | "TIME" | "TIMETZ" | "YEAR" | "INTERVAL" => 0xf87171,
        "GEOMETRY" | "POINT" | "LINESTRING" | "POLYGON" | "MULTIPOINT" | "MULTILINESTRING"
        | "MULTIPOLYGON" | "GEOMETRYCOLLECTION" | "GEOGRAPHY" => 0x818cf8,
        "ENUM" | "SET" | "JSON" | "JSONB" | "UUID" | "XML" | "UNIQUEIDENTIFIER" => 0x94a3b8,
        // Integers and anything unknown.
        _ => 0x60a5fa,
    };
    rgb(hex).into()
}

#[cfg(test)]
mod tests {
    use super::type_color;

    #[test]
    fn colours_types_by_family() {
        let same = |a, b| type_color(a) == type_color(b);
        assert!(same("int unsigned", "BIGINT"));
        assert!(same("varchar(255)", "text"));
        assert!(same("decimal(10,2)", "double"));
        assert!(!same("int", "varchar(10)"));
        assert!(!same("datetime", "blob"));
        assert!(same("something odd", "int"));
    }
}
