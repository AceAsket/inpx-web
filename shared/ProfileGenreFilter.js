const MODES = Object.freeze(['none', 'exclude', 'allow']);
const MAX_GENRES = 500;
const MAX_GENRE_LENGTH = 80;
const MAX_PRESETS = 50;
const MAX_PRESET_NAME = 80;
const RESTRICTED_BOOK_ERROR = 'Книга недоступна из-за ограничений профиля';
const RESTRICTED_EXPORT_ERROR = 'Экспорт полного каталога недоступен из-за ограничений профиля';

const BUILTIN_PRESETS = Object.freeze([
    Object.freeze({
        id: 'builtin-children',
        builtin: true,
        name: 'Детский',
        description: 'Только детские жанры',
        mode: 'allow',
        child: true,
        genres: Object.freeze([
            'child_adv',
            'child_classical',
            'child_det',
            'child_education',
            'child_folklore',
            'child_prose',
            'child_sf',
            'child_tale',
            'child_tale_rus',
            'child_verse',
            'children',
            'folk_tale',
            'foreign_children',
            'prose_game',
            'study_preschool',
            'study_scool',
        ]),
    }),
    Object.freeze({
        id: 'builtin-no-adult',
        builtin: true,
        name: 'Без 18+',
        description: 'Скрыть эротику и 18+',
        mode: 'exclude',
        child: false,
        genres: Object.freeze([
            'home_sex',
            'love_erotica',
            'love_hard',
        ]),
    }),
]);

function emptyFilter() {
    return {mode: 'none', genres: [], child: false};
}

function normalizeGenreCode(raw) {
    if (typeof raw !== 'string')
        return '';
    const code = raw.trim().toLowerCase();
    if (!code || code.length > MAX_GENRE_LENGTH)
        return '';
    if (code.includes(',') || /[\u0000-\u001f\u007f]/.test(code)) // eslint-disable-line no-control-regex
        return '';
    return code;
}

function normalizeGenresList(rawGenres, {strict = false} = {}) {
    let source = [];
    if (Array.isArray(rawGenres)) {
        source = rawGenres;
    } else if (typeof rawGenres === 'string') {
        source = rawGenres.split(',');
    } else if (strict && rawGenres != null) {
        throw new Error('Список жанров должен быть массивом');
    }

    const seen = new Set();
    for (const item of source) {
        if (strict && typeof item !== 'string')
            throw new Error('Некорректный код жанра');
        const code = normalizeGenreCode(String(item || ''));
        if (!code) {
            if (strict && String(item || '').trim() !== '')
                throw new Error('Некорректный код жанра');
            continue;
        }
        seen.add(code);
        if (seen.size > MAX_GENRES) {
            if (strict)
                throw new Error(`Можно выбрать не более ${MAX_GENRES} жанров`);
            break;
        }
    }

    return Array.from(seen).sort();
}

function normalizeFilter(value, {strict = false, isAdmin = false} = {}) {
    if (isAdmin) {
        if (strict && value && typeof value === 'object') {
            const rawMode = String(value.mode || 'none').trim().toLowerCase();
            if (rawMode !== 'none' && rawMode !== '')
                throw new Error('Нельзя ограничить жанры для профиля администратора');
        }
        return emptyFilter();
    }

    if (!value || typeof value !== 'object') {
        if (strict && value !== null && value !== undefined)
            throw new Error('Некорректный фильтр жанров');
        return emptyFilter();
    }

    const rawMode = String(value.mode ?? 'none').trim().toLowerCase() || 'none';
    if (!MODES.includes(rawMode)) {
        if (strict)
            throw new Error('Некорректный режим фильтра жанров');
        return emptyFilter();
    }

    if (rawMode === 'none')
        return emptyFilter();

    const genres = normalizeGenresList(value.genres, {strict});
    if (!genres.length) {
        if (strict)
            throw new Error('Выберите хотя бы один жанр для ограничения профиля');
        return emptyFilter();
    }

    return {
        mode: rawMode,
        genres,
        child: value.child === true,
    };
}

function isActive(filter) {
    return Boolean(
        filter
        && (filter.mode === 'exclude' || filter.mode === 'allow')
        && Array.isArray(filter.genres)
        && filter.genres.length > 0
    );
}

function isChild(filter) {
    return isActive(filter) && filter.child === true;
}

function badge(filter) {
    if (isChild(filter))
        return {kind: 'child', label: 'Детский'};
    if (isActive(filter))
        return {kind: 'restricted', label: 'Ограничен'};
    return null;
}

function parseBookGenres(rawGenre) {
    if (typeof rawGenre !== 'string' || !rawGenre)
        return [];
    const result = [];
    for (const part of rawGenre.split(',')) {
        const code = part.trim().toLowerCase();
        if (code)
            result.push(code);
    }
    return result;
}

function allowsGenreCode(filter, code) {
    if (!isActive(filter))
        return true;
    const normalized = String(code || '').trim().toLowerCase();
    if (!normalized)
        return filter.mode === 'exclude';
    const has = filter.genres.includes(normalized);
    return filter.mode === 'allow' ? has : !has;
}

function allowsBookGenreString(filter, rawGenre) {
    if (!isActive(filter))
        return true;
    const set = filter._genreSet || new Set(filter.genres);
    const genres = parseBookGenres(rawGenre);
    if (filter.mode === 'exclude')
        return !genres.some(code => set.has(code));
    return genres.some(code => set.has(code));
}

function allowsBook(filter, book) {
    if (!isActive(filter))
        return true;
    return allowsBookGenreString(filter, book && typeof book.genre === 'string' ? book.genre : '');
}

function filterGenreTree(filter, genreTree) {
    if (!Array.isArray(genreTree) || !isActive(filter))
        return genreTree;
    const set = new Set(filter.genres);
    const allowed = code => {
        const normalized = String(code || '').trim().toLowerCase();
        return filter.mode === 'allow' ? set.has(normalized) : !set.has(normalized);
    };
    const result = [];
    for (const section of genreTree) {
        if (!section || !Array.isArray(section.value))
            continue;
        const items = section.value.filter(item => item && allowed(item.value));
        if (items.length)
            result.push({...section, value: items});
    }
    return result;
}

function cacheKey(filter) {
    if (!isActive(filter))
        return '';
    return `${filter.mode}:${filter.genres.join(',')}`;
}

function normalizePresetId(raw) {
    const id = String(raw || '').trim();
    if (!id || id.length > 64)
        return '';
    if (!/^[a-zA-Z0-9_-]+$/.test(id))
        return '';
    return id;
}

function normalizePresetName(raw, {strict = false} = {}) {
    const name = String(raw || '').trim().replace(/\s+/g, ' ');
    if (!name) {
        if (strict)
            throw new Error('Укажите название пресета');
        return '';
    }
    if (name.length > MAX_PRESET_NAME) {
        if (strict)
            throw new Error(`Название пресета не должно превышать ${MAX_PRESET_NAME} символов`);
        return name.slice(0, MAX_PRESET_NAME);
    }
    if (/[\u0000-\u001f\u007f]/.test(name)) { // eslint-disable-line no-control-regex
        if (strict)
            throw new Error('Название пресета содержит недопустимые символы');
        return '';
    }
    return name;
}

function normalizePreset(value, {strict = false, generateId = null} = {}) {
    if (!value || typeof value !== 'object') {
        if (strict)
            throw new Error('Некорректные данные пресета');
        return null;
    }
    const name = normalizePresetName(value.name, {strict});
    if (!name)
        return null;
    const filter = normalizeFilter({
        mode: value.mode,
        genres: value.genres,
        child: value.child === true,
    }, {strict});
    if (!isActive(filter)) {
        if (strict)
            throw new Error('Выберите режим и хотя бы один жанр для пресета');
        return null;
    }
    const rawId = normalizePresetId(value.id);
    const id = rawId || (typeof generateId === 'function' ? generateId() : '');
    if (!id) {
        if (strict)
            throw new Error('Некорректный идентификатор пресета');
        return null;
    }
    if (id.startsWith('builtin-')) {
        if (strict)
            throw new Error('Нельзя перезаписать встроенный пресет');
        return null;
    }
    return {
        id,
        name,
        mode: filter.mode,
        genres: filter.genres,
        child: filter.child,
    };
}

function normalizePresets(list) {
    if (!Array.isArray(list))
        return [];
    const seen = new Set();
    const result = [];
    for (const item of list) {
        const preset = normalizePreset(item, {strict: false});
        if (!preset || seen.has(preset.id))
            continue;
        seen.add(preset.id);
        result.push(preset);
        if (result.length >= MAX_PRESETS)
            break;
    }
    return result;
}

module.exports = {
    MODES,
    MAX_GENRES,
    MAX_GENRE_LENGTH,
    MAX_PRESETS,
    MAX_PRESET_NAME,
    RESTRICTED_BOOK_ERROR,
    RESTRICTED_EXPORT_ERROR,
    BUILTIN_PRESETS,
    emptyFilter,
    normalizeGenreCode,
    normalizeGenresList,
    normalizeFilter,
    isActive,
    isChild,
    badge,
    parseBookGenres,
    allowsGenreCode,
    allowsBookGenreString,
    allowsBook,
    filterGenreTree,
    cacheKey,
    normalizePresetId,
    normalizePresetName,
    normalizePreset,
    normalizePresets,
};
