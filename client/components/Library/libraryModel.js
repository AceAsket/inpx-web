// Shared presentation rules. Keep server records intact for existing book actions.
const {progressPercent} = require('../../../shared/ReadingProgress');
const catalogRoutes = new Set(['/', '/author', '/series', '/title', '/books', '/for-you', '/newest', '/popular', '/bestsellers', '/extended']);
const coverCacheVersion = 'rc13';

function bookUid(book = {}) {
    return String(book._uid || book.bookUid || '').trim();
}

function progress(book = {}) {
    if (book._readerProgress?.hidden || book._readerProgress?.relinkedTo ||
        (book.unavailable && (book.hidden || book.relinkedTo))) return null;
    const value = book.percent ?? book._readerProgress?.percent;
    return value === undefined ? null : Math.max(0, Math.min(1, Number(value) || 0));
}

function coverUrl(book = {}, root = '', revision = '', thumbnail = false) {
    if (book.discoveryCoverUrl) return book.discoveryCoverUrl;
    const uid = bookUid(book);
    const cache = encodeURIComponent(revision || coverCacheVersion);
    root = String(root).replace(/\/$/, '');
    if (uid) return `${root}/cover/by-uid?uid=${encodeURIComponent(uid)}&cache=${cache}${thumbnail ? '&size=thumb' : ''}`;
    if (!book.libid) return '';
    return `${root}/cover/${book.sourceId ? `${encodeURIComponent(book.sourceId)}/` : ''}${encodeURIComponent(book.libid)}?cache=${cache}`;
}

function readable(book, config) {
    return !!(require('../../../shared/BookFormats').canRead(book.ext, config) && bookUid(book) && !book.unavailable && !book.discoveryMissingLocal);
}

function ebookReaderUrl(book, config) {
    if (/^(pdf|djvu?|zip)$/i.test(book.ext)) return '';
    if (config.ebookReaderEnabled === false || !readable(book, config)) return '';
    const root = String(config.rootPathStatic || '').replace(/\/$/, '');
    return `${root}/ebook/read?uid=${encodeURIComponent(bookUid(book))}`;
}

function recentBooks(items = []) {
    const seen = new Set();
    return items.filter(book => {
        const uid = bookUid(book);
        if (!uid || seen.has(uid) || book.hidden || book.unavailable) return false;
        seen.add(uid);
        return true;
    }).sort((a, b) => String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')));
}

function homeBooks(items = []) {
    const books = recentBooks(items);
    const current = books.find(book => book.state !== 'read' && (progress(book) || 0) < .999) || null;
    return {current, recent: books.filter(book => book !== current).slice(0, 24)};
}

function personalAccess(config = {}, settings = {}) {
    if (config.currentUserId && settings.currentUserId && config.currentUserId !== settings.currentUserId) return false;
    const profile = config.currentUserProfile || {};
    return !!config.profileAuthorized || !(config.profileLoginRequired || profile.requiresLogin);
}

function identity(config = {}, settings = {}) {
    const profileGenreFilter = require('../../../shared/ProfileGenreFilter');
    return JSON.stringify([config.rootPathStatic || '', settings.currentUserId || config.currentUserId || 'default', config.currentUserId || '',
        !!config.profileAuthorized, !!config.profileLoginRequired, !!config.currentUserProfile?.requiresLogin,
        config.discovery?.enabled !== false, settings.profileAccessToken || '', config.dbConfig?.inpxHash || '',
        profileGenreFilter.cacheKey(config.currentUserProfile?.genreFilter)]);
}

function overviewShelfColumns(width) {
    return Math.max(1, Math.min(24, Math.round((width + 20) / 150)));
}

function discoveryOptions(settings = {}, widthLimit = 0) {
    return {
        newestLimit: Math.min(24, Math.max(1, Number(settings.discoveryNewestLimit) || 8, widthLimit)),
        popularLimit: Math.min(24, Math.max(1, Number(settings.discoveryPopularLimit) || 8, widthLimit)),
        externalLimit: Math.max(8, widthLimit),
        ...(widthLimit > 8 ? {personalLimit: widthLimit} : {}),
        personalSimilarEnabled: false,
    };
}

function normalizeShelves(shelves = []) {
    return shelves.filter(shelf => shelf && typeof shelf === 'object').map((shelf, index) => ({
        ...shelf,
        id: String(shelf.id || `discovery-${index}`),
        title: String(shelf.title || 'Подборка книг'),
        books: (Array.isArray(shelf.items) ? shelf.items : Array.isArray(shelf.books) ? shelf.books : [])
            .filter(book => book && !book.hidden && !book.unavailable && (bookUid(book) || book.discoveryUrl)),
    }));
}

function genreMapFromTree(tree = []) {
    const result = new Map();
    for (const section of tree) for (const genre of section.value || [])
        if (genre.value) result.set(String(genre.value), String(genre.name || genre.value));
    return result;
}

function profileLoginError(error) {
    return error?.code === 'need_profile_login' || error?.message === 'need_profile_login';
}

module.exports = {catalogRoutes, bookUid, progress, progressPercent, coverUrl, coverCacheVersion,
    readable, ebookReaderUrl, recentBooks, homeBooks, personalAccess, identity, overviewShelfColumns, discoveryOptions, normalizeShelves, genreMapFromTree, profileLoginError};
