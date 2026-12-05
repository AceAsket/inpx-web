'use strict';

const THEME_MODES = [
    {value: 'light', label: 'Светлая'},
    {value: 'dark', label: 'Тёмная'},
    {value: 'auto', label: 'Авто'},
];

const UI_THEMES = [
    {
        id: 'emerald',
        label: 'Изумруд',
        description: 'Спокойная зелёно-бирюзовая палитра по умолчанию',
        light: {
            bg: '#f1f6f6',
            surface: '#ffffff',
            surface2: '#d7eeea',
            surface3: '#e8f0f0',
            text: '#183236',
            muted: '#52696d',
            border: '#d6e3e3',
            primary: '#00796f',
            onPrimary: '#ffffff',
            hero: '#d7eeea',
            onHero: '#005148',
            fieldBg: '#ffffff',
        },
        dark: {
            bg: '#101d23',
            surface: '#192a32',
            surface2: '#193f40',
            surface3: '#20353c',
            text: '#e3eff0',
            muted: '#abc0c5',
            border: '#334a53',
            primary: '#6bdac9',
            onPrimary: '#00382f',
            hero: '#193f40',
            onHero: '#b4f1e5',
            fieldBg: '#142229',
        },
    },
    {
        id: 'sepia',
        label: 'Бумага',
        description: 'Тёплая кремовая бумага днём и мягкий эспрессо ночью',
        light: {
            bg: '#f4ede1',
            surface: '#fbf7ef',
            surface2: '#eadbc5',
            surface3: '#efe5d6',
            text: '#2f2419',
            muted: '#6c5a47',
            border: '#dfd0bc',
            primary: '#8f4f1d',
            onPrimary: '#ffffff',
            hero: '#eadbc5',
            onHero: '#5b3010',
            fieldBg: '#fbf7ef',
        },
        dark: {
            bg: '#1b1510',
            surface: '#261e17',
            surface2: '#392a1d',
            surface3: '#30251c',
            text: '#efe5d6',
            muted: '#bfa990',
            border: '#47382b',
            primary: '#e5a467',
            onPrimary: '#241406',
            hero: '#392a1d',
            onHero: '#f5cfa3',
            fieldBg: '#1e1712',
        },
    },
    {
        id: 'oled',
        label: 'AMOLED',
        description: 'Настоящий чёрный фон ночью и чистый светлый днём',
        light: {
            bg: '#f4f5f7',
            surface: '#ffffff',
            surface2: '#e4eaf0',
            surface3: '#eceff3',
            text: '#11161c',
            muted: '#525c68',
            border: '#d5dce4',
            primary: '#0f62fe',
            onPrimary: '#ffffff',
            hero: '#e4eaf0',
            onHero: '#003799',
            fieldBg: '#ffffff',
        },
        dark: {
            bg: '#000000',
            surface: '#0b0d10',
            surface2: '#161b22',
            surface3: '#11151b',
            text: '#eef2f6',
            muted: '#9ba6b2',
            border: '#252c35',
            primary: '#58b4ff',
            onPrimary: '#041b30',
            hero: '#161b22',
            onHero: '#bce0ff',
            fieldBg: '#06080a',
        },
    },
    {
        id: 'graphite',
        label: 'Графит',
        description: 'Нейтральная сдержанная классика без лишних цветов',
        light: {
            bg: '#f2f3f5',
            surface: '#ffffff',
            surface2: '#e3e6eb',
            surface3: '#eaedf1',
            text: '#1d2129',
            muted: '#596170',
            border: '#d6dbe3',
            primary: '#3f5169',
            onPrimary: '#ffffff',
            hero: '#e3e6eb',
            onHero: '#253244',
            fieldBg: '#ffffff',
        },
        dark: {
            bg: '#141619',
            surface: '#1d2025',
            surface2: '#2a2f37',
            surface3: '#23272e',
            text: '#e9ecf1',
            muted: '#a4adb9',
            border: '#363c46',
            primary: '#9cb3cf',
            onPrimary: '#131d29',
            hero: '#2a2f37',
            onHero: '#d2dfef',
            fieldBg: '#17191d',
        },
    },
    {
        id: 'indigo',
        label: 'Индиго',
        description: 'Глубокий сине-индиго оттенок для долгого просмотра каталога',
        light: {
            bg: '#f1f4fb',
            surface: '#ffffff',
            surface2: '#dfe7fb',
            surface3: '#e8eef9',
            text: '#172038',
            muted: '#525f7d',
            border: '#d4ddf0',
            primary: '#3651b8',
            onPrimary: '#ffffff',
            hero: '#dfe7fb',
            onHero: '#20337d',
            fieldBg: '#ffffff',
        },
        dark: {
            bg: '#0e1324',
            surface: '#171f36',
            surface2: '#222f52',
            surface3: '#1c2642',
            text: '#e8eeff',
            muted: '#a5b3d4',
            border: '#303e66',
            primary: '#8ea8ff',
            onPrimary: '#0d1a47',
            hero: '#222f52',
            onHero: '#cad8ff',
            fieldBg: '#12182b',
        },
    },
    {
        id: 'eink',
        label: 'E-Ink',
        description: 'Высокий чёрно-белый контраст без теней и градиентов',
        light: {
            bg: '#ffffff',
            surface: '#ffffff',
            surface2: '#ebebeb',
            surface3: '#f5f5f5',
            text: '#000000',
            muted: '#333333',
            border: '#222222',
            primary: '#000000',
            onPrimary: '#ffffff',
            hero: '#ebebeb',
            onHero: '#000000',
            fieldBg: '#ffffff',
        },
        dark: {
            bg: '#000000',
            surface: '#000000',
            surface2: '#1f1f1f',
            surface3: '#121212',
            text: '#ffffff',
            muted: '#d4d4d4',
            border: '#bdbdbd',
            primary: '#ffffff',
            onPrimary: '#000000',
            hero: '#1f1f1f',
            onHero: '#ffffff',
            fieldBg: '#000000',
        },
    },
];

const ACCENT_PRESETS = [
    {id: 'auto', label: 'Из темы', hex: ''},
    {id: 'teal', label: 'Изумруд', hex: '#00796f'},
    {id: 'blue', label: 'Океан', hex: '#1d5bbf'},
    {id: 'indigo', label: 'Индиго', hex: '#4953b8'},
    {id: 'amber', label: 'Янтарь', hex: '#9a5412'},
    {id: 'crimson', label: 'Рубин', hex: '#b4234a'},
    {id: 'forest', label: 'Хвоя', hex: '#266d3b'},
];

const UI_DENSITIES = [
    {value: 'compact', label: 'Компактный'},
    {value: 'normal', label: 'Обычный'},
    {value: 'large', label: 'Крупный'},
];

const START_PAGES = [
    {value: 'overview', label: 'Обзор'},
    {value: 'catalog', label: 'Каталог'},
    {value: 'my-books', label: 'Мои книги'},
    {value: 'last', label: 'Последний раздел'},
];

const BOOK_CLICK_ACTIONS = [
    {value: 'actions', label: 'Меню книги'},
    {value: 'details', label: 'Карточка книги'},
    {value: 'reader', label: 'Сразу читать'},
];

const READER_THEMES = ['dark', 'oled', 'warm-dark', 'sepia', 'light', 'eink'];
const DARK_READER_THEMES = new Set(['dark', 'oled', 'warm-dark']);
const LIGHT_READER_THEMES = new Set(['light', 'sepia']);
const ALLOWED_SECTION_PATHS = new Set(['/overview', '/books', '/my-books', '/profile']);

const themeById = new Map(UI_THEMES.map(theme => [theme.id, theme]));
const minWcagRatio = 4.5;

function normalizeHex(value) {
    const raw = String(value || '').trim().toLowerCase();
    if (/^#[0-9a-f]{6}$/.test(raw))
        return raw;
    if (/^#[0-9a-f]{3}$/.test(raw))
        return `#${raw[1]}${raw[1]}${raw[2]}${raw[2]}${raw[3]}${raw[3]}`;
    return '';
}

function hexToRgb(hex) {
    const clean = normalizeHex(hex);
    if (!clean)
        return null;
    return {
        r: parseInt(clean.slice(1, 3), 16),
        g: parseInt(clean.slice(3, 5), 16),
        b: parseInt(clean.slice(5, 7), 16),
    };
}

function rgbToHex({r, g, b}) {
    const clamp = value => Math.max(0, Math.min(255, Math.round(value)));
    return `#${[clamp(r), clamp(g), clamp(b)].map(v => v.toString(16).padStart(2, '0')).join('')}`;
}

function mixHex(hexA, hexB, weight) {
    const a = hexToRgb(hexA);
    const b = hexToRgb(hexB);
    if (!a || !b)
        return normalizeHex(hexA) || normalizeHex(hexB) || '#000000';
    const t = Math.max(0, Math.min(1, Number(weight) || 0));
    return rgbToHex({
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
    });
}

function channelLuminance(channel) {
    const s = channel / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
}

function relativeLuminance(hex) {
    const rgb = hexToRgb(hex);
    if (!rgb)
        return 0;
    return 0.2126 * channelLuminance(rgb.r)
        + 0.7152 * channelLuminance(rgb.g)
        + 0.0722 * channelLuminance(rgb.b);
}

function contrastRatio(hexA, hexB) {
    const l1 = relativeLuminance(hexA);
    const l2 = relativeLuminance(hexB);
    const lighter = Math.max(l1, l2);
    const darker = Math.min(l1, l2);
    return (lighter + 0.05) / (darker + 0.05);
}

function bestTextOn(bgHex) {
    const whiteContrast = contrastRatio('#ffffff', bgHex);
    const darkContrast = contrastRatio('#11161c', bgHex);
    return whiteContrast >= darkContrast ? '#ffffff' : '#11161c';
}

function ensureMinContrast(accentHex, surfaces, isDark, minRatio = minWcagRatio) {
    const clean = normalizeHex(accentHex);
    const list = (Array.isArray(surfaces) ? surfaces : [surfaces]).map(normalizeHex).filter(Boolean);
    if (!clean || !list.length) {
        return {hex: clean, adjusted: false, rawRatio: 0, finalRatio: 0};
    }
    const minAgainst = candidate => Math.min(...list.map(surface => contrastRatio(candidate, surface)));
    const rawRatio = minAgainst(clean);
    if (rawRatio >= minRatio) {
        return {hex: clean, adjusted: false, rawRatio, finalRatio: rawRatio};
    }

    const target = isDark ? '#ffffff' : '#000000';
    let low = 0;
    let high = 1;
    let best = target;
    let bestRatio = minAgainst(target);
    for (let step = 0; step < 18; step++) {
        const mid = (low + high) / 2;
        const candidate = mixHex(clean, target, mid);
        const ratio = minAgainst(candidate);
        if (ratio >= minRatio) {
            best = candidate;
            bestRatio = ratio;
            high = mid;
        } else {
            low = mid;
        }
    }
    return {hex: best, adjusted: true, rawRatio, finalRatio: bestRatio};
}

function normalizeThemeMode(value) {
    const mode = String(value || '').trim().toLowerCase();
    return ['light', 'dark', 'auto'].includes(mode) ? mode : '';
}

function effectiveThemeMode(themeMode, legacyDarkTheme) {
    const mode = normalizeThemeMode(themeMode);
    if (mode)
        return mode;
    return legacyDarkTheme ? 'dark' : 'light';
}

function resolveEffectiveDark(themeMode, legacyDarkTheme, systemDark) {
    const mode = effectiveThemeMode(themeMode, legacyDarkTheme);
    if (mode === 'auto')
        return Boolean(systemDark);
    return mode === 'dark';
}

function normalizeUiTheme(value) {
    const id = String(value || '').trim().toLowerCase();
    return themeById.has(id) ? id : 'emerald';
}

function normalizeUiDensity(value) {
    const density = String(value || '').trim().toLowerCase();
    return ['compact', 'normal', 'large'].includes(density) ? density : 'normal';
}

function normalizeStartPage(value) {
    const startPage = String(value || '').trim().toLowerCase();
    return ['overview', 'catalog', 'my-books', 'last'].includes(startPage) ? startPage : 'overview';
}

function normalizeBookClickAction(value) {
    const action = String(value || '').trim().toLowerCase();
    return ['actions', 'details', 'reader'].includes(action) ? action : 'actions';
}

function normalizeSectionPath(path) {
    const clean = String(path || '').trim();
    return ALLOWED_SECTION_PATHS.has(clean) ? clean : '/overview';
}

function resolveStartPath(startPage, lastSection) {
    const mode = normalizeStartPage(startPage);
    if (mode === 'catalog')
        return '/books';
    if (mode === 'my-books')
        return '/my-books';
    if (mode === 'last')
        return normalizeSectionPath(lastSection);
    return '/overview';
}

function normalizeReaderTheme(theme) {
    const value = String(theme || '').trim().toLowerCase();
    return READER_THEMES.includes(value) ? value : 'dark';
}

function resolveReaderThemeForApp(savedTheme, followAppTheme, appIsDark, appUiTheme = 'emerald') {
    const normalized = normalizeReaderTheme(savedTheme);
    if (!followAppTheme)
        return normalized;

    const uiTheme = normalizeUiTheme(appUiTheme);
    if (uiTheme === 'eink' || normalized === 'eink')
        return 'eink';

    if (appIsDark) {
        if (DARK_READER_THEMES.has(normalized))
            return normalized;
        if (uiTheme === 'oled')
            return 'oled';
        if (uiTheme === 'sepia')
            return 'warm-dark';
        return 'dark';
    }

    if (LIGHT_READER_THEMES.has(normalized))
        return normalized;
    if (uiTheme === 'sepia')
        return 'sepia';
    return 'light';
}

function resolveThemeTokens(themeId, isDark, customAccentHex = '') {
    const id = normalizeUiTheme(themeId);
    const theme = themeById.get(id);
    const base = isDark ? theme.dark : theme.light;
    const palette = Object.assign({}, base);
    const requestedAccent = normalizeHex(customAccentHex);

    let accentInfo = {
        requested: '',
        effective: palette.primary,
        adjusted: false,
        rawRatio: contrastRatio(palette.primary, palette.surface),
        finalRatio: contrastRatio(palette.primary, palette.surface),
        passesAA: contrastRatio(palette.primary, palette.surface) >= minWcagRatio,
    };

    if (requestedAccent) {
        const checked = ensureMinContrast(requestedAccent, [base.surface, base.bg], Boolean(isDark), minWcagRatio);
        palette.primary = checked.hex;
        palette.onPrimary = bestTextOn(checked.hex);
        palette.surface2 = mixHex(base.surface, checked.hex, isDark ? 0.24 : 0.14);
        palette.hero = palette.surface2;
        palette.onHero = ensureMinContrast(checked.hex, [palette.hero], Boolean(isDark), minWcagRatio).hex;
        accentInfo = {
            requested: requestedAccent,
            effective: checked.hex,
            adjusted: checked.adjusted,
            rawRatio: checked.rawRatio,
            finalRatio: checked.finalRatio,
            passesAA: checked.finalRatio >= minWcagRatio,
        };
    }

    const cssVars = {
        '--app-bg': palette.bg,
        '--app-surface': palette.surface,
        '--app-surface-2': palette.surface2,
        '--app-surface-3': palette.surface3,
        '--app-text': palette.text,
        '--app-muted': palette.muted,
        '--app-border': palette.border,
        '--app-primary': palette.primary,
        '--app-link': palette.primary,
        '--app-secondary': palette.primary,
        '--app-field-bg': palette.fieldBg || palette.surface,
        '--library-on-primary': palette.onPrimary,
        '--library-hero': palette.hero,
        '--library-on-hero': palette.onHero,
        '--q-primary': palette.primary,
    };

    return {
        id,
        theme,
        isDark: Boolean(isDark),
        palette,
        cssVars,
        accentInfo,
    };
}

module.exports = {
    THEME_MODES,
    UI_THEMES,
    ACCENT_PRESETS,
    UI_DENSITIES,
    START_PAGES,
    BOOK_CLICK_ACTIONS,
    READER_THEMES,
    DARK_READER_THEMES,
    LIGHT_READER_THEMES,
    minWcagRatio,
    normalizeHex,
    hexToRgb,
    rgbToHex,
    mixHex,
    relativeLuminance,
    contrastRatio,
    bestTextOn,
    ensureMinContrast,
    normalizeThemeMode,
    effectiveThemeMode,
    resolveEffectiveDark,
    normalizeUiTheme,
    normalizeUiDensity,
    normalizeStartPage,
    normalizeBookClickAction,
    normalizeSectionPath,
    resolveStartPath,
    normalizeReaderTheme,
    resolveReaderThemeForApp,
    resolveThemeTokens,
};
