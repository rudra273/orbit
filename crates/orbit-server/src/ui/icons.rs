//! Inline SVG icons (24×24, 1.7px stroke), one meaning each. Paths omit `class=` attributes so
//! Brain graph edge assertions (`<path class=`) remain unambiguous. Every attribute is quoted
//! and every self-closing tag has a space before `/>` for strict HTML5 compatibility.

/// Orbit's logo: an "O" that is an orbit, with its moon. The same shapes as `install/icon.svg`, on
/// the tile `.brand-mark` draws.
pub const BRAND_SVG: &str = "<svg viewBox=\"0 0 512 512\" aria-hidden=\"true\">\
    <path d=\"M416.6 194.3A172 172 0 1 1 317.7 95.4A72 72 0 0 0 283.2 151.5A108 108 0 1 0 360.5 228.8A72 72 0 0 0 416.6 194.3Z\" fill=\"#ffffff\" /><circle cx=\"355\" cy=\"157\" r=\"52\" fill=\"#a9f2cc\" /></svg>";

pub const HOME: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M3 10.5 12 3l9 7.5\" /><path d=\"M5.5 9.5V20a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1V9.5\" /></svg>";

pub const CHAT: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M21 11.5a8.4 8.4 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.4 8.4 0 0 1-3.8-.9L3 21l1.9-5.7a8.4 8.4 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.4 8.4 0 0 1 3.8-.9h.5a8.48 8.48 0 0 1 8 8v.5Z\" /></svg>";

pub const AGENTS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <rect x=\"3\" y=\"4\" width=\"18\" height=\"16\" rx=\"2.5\" /><path d=\"m7.5 10 2.5 2.2-2.5 2.3\" /><path d=\"M12.5 14.5h4\" /></svg>";

pub const BRAIN: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <circle cx=\"12\" cy=\"12\" r=\"2.6\" /><circle cx=\"5.5\" cy=\"6.5\" r=\"2\" /><circle cx=\"18.5\" cy=\"6.5\" r=\"2\" /><circle cx=\"6\" cy=\"18\" r=\"2\" /><circle cx=\"18.5\" cy=\"17.5\" r=\"2\" />\
    <path d=\"M7.2 7.8 10 10.2M16.8 7.8 14 10.2M7.6 16.5 10.2 13.8M16.7 16.2 13.8 13.8\" /></svg>";

pub const SEARCH: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <circle cx=\"11\" cy=\"11\" r=\"7\" /><path d=\"m20 20-3.5-3.5\" /></svg>";

pub const MAC: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <rect x=\"3\" y=\"4\" width=\"18\" height=\"12\" rx=\"2\" /><path d=\"M2 20h20\" /></svg>";

pub const CLIENTS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M10 13a5 5 0 0 0 7.07 0l2.12-2.12a5 5 0 0 0-7.07-7.07L10.7 5.23\" /><path d=\"M14 11a5 5 0 0 0-7.07 0L4.81 13.12a5 5 0 0 0 7.07 7.07l1.41-1.41\" /></svg>";

pub const SECURITY: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10Z\" /></svg>";

pub const EMBEDDINGS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M12 3v18M3 12h18M5.6 5.6l12.8 12.8M18.4 5.6 5.6 18.4\" /></svg>";

pub const BACKUPS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4\" /><path d=\"M7 10l5 5 5-5\" /><path d=\"M12 15V3\" /></svg>";

pub const LOGOUT: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4\" /><path d=\"M16 17l5-5-5-5\" /><path d=\"M21 12H9\" /></svg>";

pub const FOLDER: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z\" /></svg>";

pub const PLUS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.9\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M12 5v14M5 12h14\" /></svg>";

pub const CLOSE: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M18 6 6 18M6 6l12 12\" /></svg>";

pub const ALERT: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M10.3 3.8 1.8 18.4A2 2 0 0 0 3.5 21h17a2 2 0 0 0 1.7-2.6L13.7 3.8a2 2 0 0 0-3.4 0Z\" /><path d=\"M12 9v4\" /><path d=\"M12 17h.01\" /></svg>";

pub const REFRESH: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M21 12a9 9 0 1 1-2.64-6.36\" /><path d=\"M21 3v6h-6\" /></svg>";

pub const CHECK: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M20 6 9 17l-5-5\" /></svg>";

pub const ARROW_RIGHT: &str = "<svg class=\"ico ico-sm\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M5 12h14\" /><path d=\"m13 6 6 6-6 6\" /></svg>";

pub const APPS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"currentColor\" aria-hidden=\"true\">\
    <circle cx=\"6\" cy=\"6\" r=\"1.7\" /><circle cx=\"12\" cy=\"6\" r=\"1.7\" /><circle cx=\"18\" cy=\"6\" r=\"1.7\" /><circle cx=\"6\" cy=\"12\" r=\"1.7\" /><circle cx=\"12\" cy=\"12\" r=\"1.7\" /><circle cx=\"18\" cy=\"12\" r=\"1.7\" /><circle cx=\"6\" cy=\"18\" r=\"1.7\" /><circle cx=\"12\" cy=\"18\" r=\"1.7\" /><circle cx=\"18\" cy=\"18\" r=\"1.7\" /></svg>";

pub const SETTINGS: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M4 6h9M19 6h1M4 12h1M11 12h9M4 18h7M17 18h3\" /><circle cx=\"16\" cy=\"6\" r=\"2.4\" /><circle cx=\"8\" cy=\"12\" r=\"2.4\" /><circle cx=\"14\" cy=\"18\" r=\"2.4\" /></svg>";

pub const BACK: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M20 12H4\" /><path d=\"m11 5-7 7 7 7\" /></svg>";

pub const SCREEN: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <rect x=\"3\" y=\"4\" width=\"18\" height=\"13\" rx=\"2\" /><path d=\"M8 21h8M12 17v4\" /></svg>";

pub const PHONE: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <rect x=\"7\" y=\"2.5\" width=\"10\" height=\"19\" rx=\"2.5\" /><path d=\"M11 18.5h2\" /></svg>";

pub const BELL: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M6 9.5a6 6 0 0 1 12 0c0 5.5 2 7 2 7H4s2-1.5 2-7Z\" /><path d=\"M10 20a2.2 2.2 0 0 0 4 0\" /></svg>";

pub const SPARK: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M11 4l1.9 5.1L18 11l-5.1 1.9L11 18l-1.9-5.1L4 11l5.1-1.9L11 4Z\" /><path d=\"M19 16v4M17 18h4\" /></svg>";

pub const MORE_VERT: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <circle cx=\"12\" cy=\"5\" r=\"1\" fill=\"currentColor\" /><circle cx=\"12\" cy=\"12\" r=\"1\" fill=\"currentColor\" /><circle cx=\"12\" cy=\"19\" r=\"1\" fill=\"currentColor\" /></svg>";

pub const POWER: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M12 3v9\" /><path d=\"M7 6.3a8 8 0 1 0 10 0\" /></svg>";

pub const KEYBOARD: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <rect x=\"2.5\" y=\"6\" width=\"19\" height=\"12\" rx=\"2\" /><path d=\"M6.5 10h.01M10 10h.01M13.5 10h.01M17 10h.01M8 14h8\" /></svg>";

pub const CLIPBOARD: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <rect x=\"5\" y=\"4.5\" width=\"14\" height=\"16.5\" rx=\"2\" /><path d=\"M9 4.5V3h6v1.5M9 11h6M9 15h4\" /></svg>";

pub const HISTORY: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M3.5 12a8.5 8.5 0 1 0 2.6-6.1L3.5 8.4\" /><path d=\"M3.5 3.8v4.6h4.6\" /><path d=\"M12 7.5V12l3 2\" /></svg>";

pub const SEND: &str = "<svg class=\"ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">\
    <path d=\"M12 19V5\" /><path d=\"m6 11 6-6 6 6\" /></svg>";
