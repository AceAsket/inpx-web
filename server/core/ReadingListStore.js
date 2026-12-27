const fs = require('fs-extra');
const path = require('path');
const crypto = require('crypto');
const profilePassword = require('./ProfilePassword');
const profileOpdsPassword = require('./ProfileOpdsPassword');
const profileTotp = require('./ProfileTotp');
const trustedDevices = require('./ProfileTrustedDevices');
const profileAuthPolicy = require('./ProfileAuthPolicy');
const profileGenreFilter = require('../../shared/ProfileGenreFilter');
const overviewShelves = require('../../shared/OverviewShelves');
const {READ_PERCENT, visibleProgress} = require('../../shared/ReadingProgress');
const uiPreferences = require('../../shared/UiPreferences');
const bookFormats = require('../../shared/BookFormats');
const {withFileTransaction} = require('./FilePersistence');
const progressJournal = require('./ReaderProgressJournal');

const readerPreferencesVersion = 2;
const readerProgressFieldLimits = {bookUid: 512, sectionId: 4096, updatedAt: 128};
const maxOverviewShelves = 8;
const overviewShelfCandidateLimit = 256;

function overviewShelfIds(value, allowed) {
    if (!Array.isArray(value)) return [];
    const ids = new Set();
    for (const id of value) {
        if (typeof id === 'string' && allowed.has(id)) ids.add(id);
        if (ids.size === maxOverviewShelves) break;
    }
    return [...ids];
}

function boundedProgressField(value, field) {
    const text = String(value ?? '').trim();
    if (text.length > readerProgressFieldLimits[field])
        throw new Error(`Слишком длинное поле прогресса чтения: ${field}`);
    return text;
}

function logWarning(message) {
    try {
        new (require('./AppLogger'))().log(LM_WARN, message);
    } catch (e) {
        console.warn(message);
    }
}

class ReadingListStore {
    constructor(config) {
        this.config = config;
        this.file = path.join(config.dataDir, 'reading-lists.json');
        this.progressFile = path.join(config.dataDir, progressJournal.fileName);
        this.assets = new (require('./ReaderAssets').ReaderAssets)(config);
    }

    makeDefaultData() {
        return {
            version: 5,
            users: [this.makeDefaultUser()],
            lists: [],
            sharedDiscoveryConfig: this.normalizeSharedDiscoveryConfig(),
            metadataOverrides: {},
        };
    }

    get profileAuthPolicy() {
        return this.loadedProfileAuthPolicy || profileAuthPolicy.defaults;
    }

    updateCachedProfileAuthPolicy(value, {invalidateSnapshot = false} = {}) {
        if (invalidateSnapshot) this.loaded = null;
        this.loadedProfileAuthPolicy = Object.freeze(profileAuthPolicy.normalize(value));
    }

    async ensureData() {
        await fs.ensureDir(path.dirname(this.file));

        if (!await fs.pathExists(this.file)) {
            await this.save(this.makeDefaultData());
        }
    }

    makeId() {
        return crypto.randomBytes(8).toString('hex');
    }

    nowIso() {
        return new Date().toISOString();
    }

    normalizeName(name) {
        return String(name || '').replace(/\s+/g, ' ').trim();
    }

    validateName(name) {
        const normalized = this.normalizeName(name);
        if (!normalized)
            throw new Error('Название списка не должно быть пустым');
        if (normalized.length > 120)
            throw new Error('Название списка слишком длинное');
        return normalized;
    }

    validateUserName(name) {
        const normalized = this.normalizeName(name);
        if (!normalized)
            throw new Error('Имя пользователя не должно быть пустым');
        if (normalized.length > 80)
            throw new Error('Имя пользователя слишком длинное');
        return normalized;
    }

    normalizeLogin(login) {
        return String(login || '').trim().toLowerCase();
    }

    validateLogin(login) {
        const normalized = this.normalizeLogin(login);
        if (!normalized)
            return '';
        if (!/^[a-z0-9._-]{3,64}$/i.test(normalized))
            throw new Error('Логин должен содержать 3-64 символа: буквы, цифры, точку, дефис или подчёркивание');
        return normalized;
    }

    adminLogin() {
        return this.validateLogin(this.config.adminLogin || 'admin');
    }

    // Without a configured password the admin gets a random one, printed once to the log:
    // a fixed default would let anyone who reaches the server in as admin.
    adminPassword() {
        if (!this.config.adminPassword) this.reportGeneratedAdminPassword(crypto.randomBytes(12).toString('base64url'));
        return String(this.config.adminPassword);
    }

    reportGeneratedAdminPassword(password) {
        this.config.adminPassword = password;
        logWarning(`Admin profile "${this.adminLogin()}" password: ${password} `
            + '(generated; set INPX_ADMIN_PASSWORD or --admin-password to choose one)');
    }

    async initialize() {
        const native = await progressJournal.bootstrapAdmin(this.file,this.progressFile,{
            login:this.adminLogin(),password:String(this.config.adminPassword || '').toWellFormed(),reset:!!this.config.resetAdminPassword,
        });
        if (native) {
            if (native.generatedPassword) this.reportGeneratedAdminPassword(native.generatedPassword);
            this.config.resetAdminPassword = false;
        }
        return this.loadSnapshot(native?.stamp);
    }

    // Installs made before the random default still have admin/admin.
    async warnIfDefaultAdminPassword() {
        const admin = (await this.load()).users.find(item => item.isAdmin);
        if (admin && admin.passwordHash && await profilePassword.verify(admin.passwordHash, admin.login, 'admin'))
            logWarning(`Admin profile "${admin.login}" still uses the password "admin": change it in the profile settings`);
    }

    makeAdminUser() {
        const now = this.nowIso();
        const login = this.adminLogin();
        return {
            id: 'admin',
            name: 'Администратор',
            login,
            passwordHash: '',
            emailTo: '',
            telegramChatId: '',
            opdsEnabled: false,
            opdsAuthEnabled: false,
            isAdmin: true,
            readerProgressGeneration: 0,
            readerProgressResetAt: '',
            createdAt: now,
            updatedAt: now,
        };
    }

    normalizeBookUid(bookUid) {
        return String(bookUid || '').trim();
    }

    normalizeVisibility(value) {
        return (value === 'opds' ? 'opds' : 'private');
    }

    normalizeReaderTheme(theme) {
        const value = String(theme || '').trim().toLowerCase();
        return (['light', 'sepia', 'dark', 'oled', 'warm-dark', 'eink'].includes(value) ? value : 'dark');
    }

    normalizeReaderRuntimeSettings(value = {}, defaults = {}) {
        const setting = (key, fallback) => (
            utilsHasProp(value, key)
                ? value[key]
                : (utilsHasProp(defaults, key) ? defaults[key] : fallback)
        );
        const fontFamily = String(setting('fontFamily', 'serif')).trim().toLowerCase();
        const contentWidthMode = String(setting('contentWidthMode', 'fixed')).trim().toLowerCase();
        const pagedSpreadMode = String(setting('pagedSpreadMode', 'single')).trim().toLowerCase();
        const textAlign = String(setting('textAlign', 'justify')).trim().toLowerCase();
        const clampFloat = (key, fallback, min, max, scale) => {
            const raw = setting(key, fallback);
            const parsed = (raw === '' || raw === null || raw === undefined || typeof raw === 'boolean') ? NaN : Number(raw);
            const value = Number.isFinite(parsed) ? parsed : fallback;
            const rounded = Math.round(Math.max(min, Math.min(max, value)) * scale) / scale;
            return rounded === 0 ? 0 : rounded;
        };
        return {
            readMode: (String(setting('readMode', '')).trim().toLowerCase() === 'paged' ? 'paged' : 'scroll'),
            pagedNavigation: (String(setting('pagedNavigation', '')).trim().toLowerCase() === 'wheel' ? 'wheel' : 'tap'),
            pagedDirection: (String(setting('pagedDirection', '')).trim().toLowerCase() === 'horizontal' ? 'horizontal' : 'vertical'),
            pageAnimation: (['none', 'soft', 'slide'].includes(String(setting('pageAnimation', '')).trim().toLowerCase())
                ? String(setting('pageAnimation', '')).trim().toLowerCase()
                : 'soft'),
            pageAnimationSpeed: (['fast', 'normal', 'slow'].includes(String(setting('pageAnimationSpeed', '')).trim().toLowerCase())
                ? String(setting('pageAnimationSpeed', '')).trim().toLowerCase()
                : 'normal'),
            showStatusBar: (value.showStatusBar !== false),
            statusBarClock: (value.statusBarClock === true),
            statusBarProgressBar: (value.statusBarProgressBar === true),
            statusBarProgressPosition: (String(setting('statusBarProgressPosition', '')).trim().toLowerCase() === 'side' ? 'side' : 'bottom'),
            statusBarRemaining: (value.statusBarRemaining === true),
            statusBarAlign: (String(setting('statusBarAlign', '')).trim().toLowerCase() === 'edge' ? 'edge' : 'center'),
            statusBarSize: Math.max(10, Math.min(18, parseInt(setting('statusBarSize', 12), 10) || 12)),
            fontFamily: (['serif', 'sans', 'mono', 'system'].includes(fontFamily) ? fontFamily : 'serif'),
            fontSize: Math.max(14, Math.min(30, parseInt(setting('fontSize', 18), 10) || 18)),
            lineHeight: Math.max(1.15, Math.min(2.2, Number(setting('lineHeight', 1.7)) || 1.7)),
            textAlign: (textAlign === 'left' ? 'left' : 'justify'),
            hyphens: (value.hyphens === true),
            letterSpacing: clampFloat('letterSpacing', 0, -0.04, 0.15, 100),
            paragraphIndent: clampFloat('paragraphIndent', 0, 0, 3, 10),
            paragraphSpacing: clampFloat('paragraphSpacing', 0.8, 0, 2, 20),
            textShadow: (setting('textShadow', false) === true),
            contentWidth: Math.max(480, Math.min(2200, parseInt(setting('contentWidth', 1040), 10) || 1040)),
            contentWidthMode: (contentWidthMode === 'viewport' ? 'viewport' : 'fixed'),
            backgroundImage: String(setting('backgroundImage', '') || '').trim(),
            backgroundImageName: String(setting('backgroundImageName', '') || '').trim().slice(0, 160),
            backgroundTransparentPages: (value.backgroundTransparentPages === true),
            backgroundTransparentStatus: (value.backgroundTransparentStatus === true),
            pagedSpreadMode: (pagedSpreadMode === 'dual' ? 'dual' : 'single'),
            dualPageGap: Math.max(0, Math.min(240, parseInt(setting('dualPageGap', 28), 10) || 0)),
            pageVerticalPadding: Math.max(0, Math.min(160, parseInt(setting('pageVerticalPadding', 18), 10) || 0)),
            pageHorizontalPadding: Math.max(0, Math.min(220, parseInt(setting('pageHorizontalPadding', 18), 10) || 0)),
            pagePaddingTop: Math.max(0, Math.min(160, parseInt(setting('pagePaddingTop', setting('pageVerticalPadding', 18)), 10) || 0)),
            pagePaddingBottom: Math.max(0, Math.min(160, parseInt(setting('pagePaddingBottom', setting('pageVerticalPadding', 22)), 10) || 0)),
            pagePaddingLeft: Math.max(0, Math.min(220, parseInt(setting('pagePaddingLeft', setting('pageHorizontalPadding', 18)), 10) || 0)),
            pagePaddingRight: Math.max(0, Math.min(220, parseInt(setting('pagePaddingRight', setting('pageHorizontalPadding', 18)), 10) || 0)),
            pageOuterGap: Math.max(0, Math.min(220, parseInt(setting('pageOuterGap', 28), 10) || 0)),
            pageOuterGapTop: Math.max(0, Math.min(220, parseInt(setting('pageOuterGapTop', setting('pageOuterGap', 28)), 10) || 0)),
            pageOuterGapBottom: Math.max(0, Math.min(220, parseInt(setting('pageOuterGapBottom', setting('pageOuterGap', 28)), 10) || 0)),
            einkContrast: Math.max(72, Math.min(100, parseInt(setting('einkContrast', 92), 10) || 92)),
            einkPaperTone: Math.max(84, Math.min(99, parseInt(setting('einkPaperTone', 94), 10) || 94)),
            einkInkTone: Math.max(4, Math.min(26, parseInt(setting('einkInkTone', 10), 10) || 10)),
        };
    }

    normalizeReaderDeviceSettings(value = {}, defaults = {}) {
        if (!value || typeof(value) !== 'object')
            return {};

        const hasOwn = key => utilsHasProp(value, key);
        const normalized = this.normalizeReaderRuntimeSettings(Object.assign({}, defaults, value), defaults);
        const allowed = [
            'readMode',
            'pagedNavigation',
            'pagedDirection',
            'pageAnimation',
            'pageAnimationSpeed',
            'contentWidth',
            'contentWidthMode',
            'pagedSpreadMode',
            'dualPageGap',
            'pageVerticalPadding',
            'pageHorizontalPadding',
            'pagePaddingTop',
            'pagePaddingBottom',
            'pagePaddingLeft',
            'pagePaddingRight',
            'pageOuterGap',
            'pageOuterGapTop',
            'pageOuterGapBottom',
        ];
        const result = {};
        for (const key of allowed) {
            if (hasOwn(key))
                result[key] = normalized[key];
        }

        if (hasOwn('pageVerticalPadding')) {
            if (!hasOwn('pagePaddingTop'))
                result.pagePaddingTop = normalized.pagePaddingTop;
            if (!hasOwn('pagePaddingBottom'))
                result.pagePaddingBottom = normalized.pagePaddingBottom;
        }
        if (hasOwn('pageHorizontalPadding')) {
            if (!hasOwn('pagePaddingLeft'))
                result.pagePaddingLeft = normalized.pagePaddingLeft;
            if (!hasOwn('pagePaddingRight'))
                result.pagePaddingRight = normalized.pagePaddingRight;
        }
        if (hasOwn('pageOuterGap')) {
            if (!hasOwn('pageOuterGapTop'))
                result.pageOuterGapTop = normalized.pageOuterGapTop;
            if (!hasOwn('pageOuterGapBottom'))
                result.pageOuterGapBottom = normalized.pageOuterGapBottom;
        }

        return result;
    }

    normalizeReaderPreferences(value = {}) {
        const source = (value && typeof(value) === 'object') ? value : {};
        const sourceVersion = Math.max(0, parseInt(source.readerPreferencesVersion, 10) || 0);
        const preferences = (sourceVersion < readerPreferencesVersion)
            ? Object.assign({}, source, {
                textShadow: false,
                einkProfile: Object.assign({}, source.einkProfile || {}, {textShadow: false}),
            })
            : source;
        const defaults = {
            readMode: 'scroll',
            pagedNavigation: 'tap',
            pagedDirection: 'vertical',
            pageAnimation: 'soft',
            pageAnimationSpeed: 'normal',
            showStatusBar: true,
            statusBarClock: false,
            statusBarProgressBar: false,
            statusBarProgressPosition: 'bottom',
            statusBarRemaining: false,
            statusBarAlign: 'center',
            statusBarSize: 12,
            fontFamily: 'serif',
            fontSize: 18,
            lineHeight: 1.7,
            textAlign: 'justify',
            hyphens: false,
            letterSpacing: 0,
            paragraphIndent: 0,
            paragraphSpacing: 0.8,
            textShadow: false,
            contentWidth: 1040,
            contentWidthMode: 'fixed',
            backgroundImage: '',
            backgroundImageName: '',
            backgroundTransparentPages: false,
            backgroundTransparentStatus: false,
            pagedSpreadMode: 'single',
            dualPageGap: 28,
            pageVerticalPadding: 18,
            pageHorizontalPadding: 18,
            pagePaddingTop: 18,
            pagePaddingBottom: 22,
            pagePaddingLeft: 18,
            pagePaddingRight: 18,
            pageOuterGap: 28,
            pageOuterGapTop: 28,
            pageOuterGapBottom: 28,
            einkContrast: 92,
            einkPaperTone: 94,
            einkInkTone: 10,
        };
        const einkDefaults = {
            readMode: 'paged',
            pagedNavigation: 'tap',
            pagedDirection: 'vertical',
            pageAnimation: 'none',
            pageAnimationSpeed: 'fast',
            showStatusBar: true,
            statusBarClock: false,
            statusBarProgressBar: false,
            statusBarProgressPosition: 'bottom',
            statusBarRemaining: false,
            statusBarAlign: 'center',
            statusBarSize: 12,
            fontFamily: 'serif',
            fontSize: 19,
            lineHeight: 1.8,
            textAlign: 'justify',
            hyphens: false,
            letterSpacing: 0,
            paragraphIndent: 0,
            paragraphSpacing: 0.8,
            textShadow: false,
            contentWidth: 920,
            contentWidthMode: 'fixed',
            backgroundImage: '',
            backgroundImageName: '',
            backgroundTransparentPages: false,
            backgroundTransparentStatus: false,
            pagedSpreadMode: 'single',
            dualPageGap: 28,
            pageVerticalPadding: 18,
            pageHorizontalPadding: 18,
            pagePaddingTop: 18,
            pagePaddingBottom: 22,
            pagePaddingLeft: 18,
            pagePaddingRight: 18,
            pageOuterGap: 28,
            pageOuterGapTop: 28,
            pageOuterGapBottom: 28,
            einkContrast: 92,
            einkPaperTone: 94,
            einkInkTone: 10,
        };
        const einkProfile = this.normalizeReaderRuntimeSettings(preferences.einkProfile || {}, einkDefaults);
        einkProfile.regularProfile = this.normalizeReaderDeviceSettings((preferences.einkProfile || {}).regularProfile || {}, einkDefaults);
        einkProfile.compactProfile = this.normalizeReaderDeviceSettings((preferences.einkProfile || {}).compactProfile || {}, einkDefaults);

        return {
            readerPreferencesVersion,
            theme: this.normalizeReaderTheme(preferences.theme),
            followAppTheme: preferences.followAppTheme === true,
            ...this.normalizeReaderRuntimeSettings(preferences, defaults),
            showPageFootnotes: preferences.showPageFootnotes !== false,
            regularProfile: this.normalizeReaderDeviceSettings(preferences.regularProfile || {}, defaults),
            compactProfile: this.normalizeReaderDeviceSettings(preferences.compactProfile || {}, defaults),
            einkProfile,
        };
    }

    normalizeDiscoveryMetrics(value = {}) {
        const validMetricKeys = [
            'impression',
            'open',
            'start',
            'save',
            'download',
            'feedback',
            'more_like_this',
            'not_interested',
            'dislike_author',
            'dislike_genre',
            'already_read',
            'ignore_for_taste',
        ];
        const normalizeCounts = (row = {}) => Object.fromEntries(
            validMetricKeys.map(key => [key, Math.max(0, Math.min(1000000000, parseInt(row && row[key], 10) || 0))])
        );
        const shelves = Object.fromEntries(
            Object.entries(value.shelves && typeof(value.shelves) === 'object' ? value.shelves : {})
                .map(([shelfId, row]) => {
                    const id = String(shelfId || '').trim().toLowerCase().replace(/[^a-z0-9_-]+/g, '-').slice(0, 80);
                    if (!id)
                        return null;
                    return [id, Object.assign(normalizeCounts(row), {
                        lastEventAt: String(row && row.lastEventAt || '').trim(),
                    })];
                })
                .filter(Boolean)
                .sort((a, b) => String(a[1].lastEventAt || '').localeCompare(String(b[1].lastEventAt || '')))
                .slice(-100)
        );

        return {
            totals: normalizeCounts(value.totals),
            shelves,
        };
    }

    normalizeDiscoveryPreferences(value = {}) {
        const hiddenBooks = Array.from(new Set(
            (Array.isArray(value.hiddenBooks) ? value.hiddenBooks : [])
                .map((bookUid) => this.normalizeBookUid(bookUid))
                .filter(Boolean)
        )).slice(0, 5000);
        const validFeedbackKinds = new Set([
            'more_like_this',
            'not_interested',
            'dislike_author',
            'dislike_genre',
            'already_read',
            'ignore_for_taste',
        ]);
        const feedback = Object.fromEntries(
            Object.entries(value.feedback && typeof(value.feedback) === 'object' ? value.feedback : {})
                .map(([bookUid, row]) => {
                    const normalizedBookUid = this.normalizeBookUid(bookUid);
                    const kind = String(row && row.kind || '').trim().toLowerCase();
                    if (!normalizedBookUid || !validFeedbackKinds.has(kind))
                        return null;
                    return [normalizedBookUid, {
                        kind,
                        updatedAt: String(row && row.updatedAt || '').trim(),
                    }];
                })
                .filter(Boolean)
                .sort((a, b) => String(a[1].updatedAt || '').localeCompare(String(b[1].updatedAt || '')))
                .slice(-5000)
        );
        const events = Object.fromEntries(
            Object.entries(value.events && typeof(value.events) === 'object' ? value.events : {})
                .map(([bookUid, row]) => {
                    const normalizedBookUid = this.normalizeBookUid(bookUid);
                    if (!normalizedBookUid || !row || typeof(row) !== 'object')
                        return null;
                    const normalizeCount = count => Math.max(0, Math.min(10000, parseInt(count, 10) || 0));
                    return [normalizedBookUid, {
                        impressionCount: normalizeCount(row.impressionCount),
                        openCount: normalizeCount(row.openCount),
                        startCount: normalizeCount(row.startCount),
                        lastShownAt: String(row.lastShownAt || '').trim(),
                        lastOpenedAt: String(row.lastOpenedAt || '').trim(),
                        lastStartedAt: String(row.lastStartedAt || '').trim(),
                        lastEventAt: String(row.lastEventAt || '').trim(),
                    }];
                })
                .filter(Boolean)
                .sort((a, b) => String(a[1].lastEventAt || '').localeCompare(String(b[1].lastEventAt || '')))
                .slice(-5000)
        );
        const normalizeTasteList = (items, maxItems, maxLength) => Array.from(new Set(
            (Array.isArray(items) ? items : [])
                .map(item => String(item || '').replace(/\s+/g, ' ').trim())
                .filter(item => item && item.length <= maxLength)
        )).slice(0, maxItems);
        const tasteValue = (value.taste && typeof(value.taste) === 'object' ? value.taste : {});
        const taste = {
            genres: normalizeTasteList(tasteValue.genres, 20, 80).map(item => item.toLowerCase()),
            authors: normalizeTasteList(tasteValue.authors, 20, 160),
            languages: normalizeTasteList(tasteValue.languages, 10, 20).map(item => item.toLowerCase()),
            explorationRatio: Math.max(0.1, Math.min(0.3, Number(tasteValue.explorationRatio) || 0.15)),
            completedAt: String(tasteValue.completedAt || '').trim(),
            promptDismissedAt: String(tasteValue.promptDismissedAt || '').trim(),
            updatedAt: String(tasteValue.updatedAt || '').trim(),
        };

        return {
            hiddenBooks,
            feedback,
            events,
            taste,
            metrics: this.normalizeDiscoveryMetrics(value.metrics),
        };
    }

    normalizeSharedDiscoveryConfig(value = {}) {
        const sourceValue = String(value.externalSource || 'none').trim().toLowerCase();
        return {
            externalSource: (sourceValue && sourceValue !== 'none' ? 'web-page' : 'none'),
            externalName: String(value.externalName || '').trim(),
            externalUrl: String(value.externalUrl || '').trim(),
            externalLimit: Math.max(1, Math.min(parseInt(value.externalLimit, 10) || 8, 24)),
            externalTtlMinutes: Math.max(1440, Math.min(parseInt(value.externalTtlMinutes, 10) || 1440, 10080)),
        };
    }

    normalizeReaderProgress(value = {}) {
        const result = {};
        for (const [bookUid, row] of Object.entries(value || {})) {
            const normalizedBookUid = this.normalizeBookUid(bookUid);
            if (!normalizedBookUid || !row || typeof(row) !== 'object')
                continue;

            const percent = Number(row.percent);
            const pageIndex = Number(row.pageIndex);
            const textOffset = Number(row.textOffset);
            result[normalizedBookUid] = {
                percent: Number.isFinite(percent) ? Math.max(0, Math.min(1, percent)) : 0,
                sectionId: String(row.sectionId || '').trim(),
                pageIndex: Number.isFinite(pageIndex) ? Math.max(0, Math.round(pageIndex)) : 0,
                textOffset: Number.isFinite(textOffset) ? Math.max(-1, Math.round(textOffset)) : -1,
                textSnippet: String(row.textSnippet || '').trim().slice(0, 240),
                updatedAt: String(row.updatedAt || '').trim(),
                hidden: (row.hidden === true),
                generation: Math.max(0, parseInt(row.generation, 10) || 0),
                revision: Math.max(0, parseInt(row.revision, 10) || 0),
                ...(row.relinkedTo ? {relinkedTo: this.normalizeBookUid(row.relinkedTo)} : {}),
                ...this.extractSavedBookMeta(row),
            };
        }
        return result;
    }

    extractSavedBookMeta(row = {}, fallback = {}) {
        const pick = (key, max, lower = false) => {
            const raw = String((row && row[key]) || (fallback && fallback[key]) || '').trim().slice(0, max);
            return lower ? raw.toLowerCase() : raw;
        };
        const out = {};
        const bookTitle = pick('bookTitle', 240);
        const bookAuthor = pick('bookAuthor', 240);
        const bookSeries = pick('bookSeries', 180);
        const bookExt = pick('bookExt', 24, true);
        if (bookTitle) out.bookTitle = bookTitle;
        if (bookAuthor) out.bookAuthor = bookAuthor;
        if (bookSeries) out.bookSeries = bookSeries;
        if (bookExt) out.bookExt = bookExt;
        return out;
    }

    bookMetaSnapshot(book = null) {
        if (!book || typeof book !== 'object')
            return {};
        return this.extractSavedBookMeta({
            bookTitle: book.title,
            bookAuthor: book.author,
            bookSeries: book.series,
            bookExt: book.ext,
        });
    }

    normalizeAudioProgress(value = {}) {
        const result = {};
        for (const [key, row] of Object.entries(value || {}).slice(-2000)) {
            if (!row || typeof row !== 'object' || key.length > 512) continue;
            result[key] = {
                chapter: Math.max(0, Math.min(100000, Math.floor(Number(row.chapter) || 0))),
                time: Math.max(0, Math.min(604800, Number(row.time) || 0)),
                rate: Math.max(0.5, Math.min(3, Number(row.rate) || 1)),
                revision: Math.max(0, Math.floor(Number(row.revision) || 0)),
                updatedAt: String(row.updatedAt || '').slice(0, 40),
            };
        }
        return result;
    }

    async audioPosition(userId, bookUid, variant, patch = null) {
        const uid = this.normalizeBookUid(bookUid);
        if (!uid || uid.length > 447 || typeof variant !== 'string' || !variant || variant.length > 12000)
            throw new Error('Некорректный идентификатор аудио');
        const execute = async() => {
            const {data, user} = await this.resolveUser(userId);
            user.audioProgress = this.normalizeAudioProgress(user.audioProgress);
            const key = `${uid}:${require('crypto').createHash('sha256').update(variant).digest('hex')}`;
            const current = user.audioProgress[key] || {revision: 0};
            if (!patch) return current;
            if (Number(patch.baseRevision) !== current.revision) return {...current, conflict: true};
            const next = this.normalizeAudioProgress({[key]: {...patch, revision: current.revision + 1, updatedAt: this.nowIso()}})[key];
            user.audioProgress[key] = next;
            await this.save(data);
            return next;
        };
        return patch ? this.withProgressMutation(execute) : execute();
    }

    normalizeReaderBookmarks(value = {}) {
        const result = {};

        for (const [bookUid, rows] of Object.entries(value || {})) {
            const normalizedBookUid = this.normalizeBookUid(bookUid);
            if (!normalizedBookUid || !Array.isArray(rows))
                continue;

            const seenIds = new Set();
            const highlightColors = new Set(['yellow', 'green', 'blue', 'pink', 'purple']);
            result[normalizedBookUid] = rows
                .map((row) => {
                    const normalized = {
                        id: String(row && row.id ? row.id : '').trim() || this.makeId(),
                        sectionId: String(row && row.sectionId ? row.sectionId : '').trim(),
                        title: this.normalizeName(row && row.title ? row.title : '') || 'Закладка',
                        excerpt: this.normalizeName(row && row.excerpt ? row.excerpt : ''),
                        note: this.normalizeName(row && row.note ? row.note : ''),
                        percent: Number.isFinite(Number(row && row.percent)) ? Math.max(0, Math.min(1, Number(row.percent))) : 0,
                        createdAt: String(row && row.createdAt ? row.createdAt : '').trim() || this.nowIso(),
                    };
                    const color = String(row && row.color ? row.color : '').trim().toLowerCase();
                    if (highlightColors.has(color))
                        normalized.color = color;
                    const textOffset = row && row.textOffset !== undefined && row.textOffset !== null && row.textOffset !== ''
                        ? Math.round(Number(row.textOffset))
                        : -1;
                    if (Number.isFinite(textOffset) && textOffset >= 0 && textOffset <= 100000000)
                        normalized.textOffset = textOffset;
                    const length = row && row.length !== undefined && row.length !== null && row.length !== ''
                        ? Math.round(Number(row.length))
                        : 0;
                    if (Number.isFinite(length) && length >= 1 && length <= 2000)
                        normalized.length = length;
                    return normalized;
                })
                .filter((item) => {
                    if (!item.id || seenIds.has(item.id))
                        return false;
                    seenIds.add(item.id);
                    return true;
                })
                .sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')));
        }

        return result;
    }

    normalizeMetadataPatch(value = {}) {
        const result = {};
        if (Object.prototype.hasOwnProperty.call(value, 'title')) {
            result.title = this.normalizeName(value.title);
            if (!result.title)
                throw new Error('Название книги не должно быть пустым');
        }
        if (Object.prototype.hasOwnProperty.call(value, 'author')) {
            result.author = this.normalizeName(value.author);
            if (!result.author)
                throw new Error('Автор книги не должен быть пустым');
        }
        if (Object.prototype.hasOwnProperty.call(value, 'series'))
            result.series = this.normalizeName(value.series);
        if (Object.prototype.hasOwnProperty.call(value, 'serno')) {
            const serno = parseInt(value.serno, 10);
            result.serno = Number.isFinite(serno) && serno > 0 ? serno : '';
        }
        return result;
    }

    normalizeMetadataOverrides(value = {}) {
        const result = {};
        for (const [bookUid, row] of Object.entries(value || {})) {
            const uid = this.normalizeBookUid(bookUid);
            if (!uid || !row || typeof(row) !== 'object')
                continue;

            const patch = this.normalizeMetadataPatch(row);
            if (Object.keys(patch).length) {
                result[uid] = Object.assign(patch, {
                    updatedAt: String(row.updatedAt || '').trim() || this.nowIso(),
                });
            }
        }
        return result;
    }

    makeDefaultUser() {
        const now = this.nowIso();
        return {
            id: 'default',
            name: 'Без профиля',
            login: '',
            passwordHash: '',
            emailTo: '',
            telegramChatId: '',
            opdsEnabled: true,
            opdsAuthEnabled: false,
            readerPreferences: this.normalizeReaderPreferences(),
            readerProgress: {},
            readerProgressGeneration: 0,
            readerProgressResetAt: '',
            readerBookmarks: {},
            discoveryPreferences: this.normalizeDiscoveryPreferences(),
            createdAt: now,
            updatedAt: now,
        };
    }

    normalizeEntries(entries) {
        const result = [];
        const seen = new Set();

        for (const row of (Array.isArray(entries) ? entries : [])) {
            let entry;
            if (typeof(row) === 'string') {
                entry = {
                    bookUid: this.normalizeBookUid(row),
                    read: false,
                };
            } else {
                entry = {
                    bookUid: this.normalizeBookUid(row.bookUid || row.uid || row.id),
                    read: !!row.read,
                    ...this.extractSavedBookMeta(row),
                };
            }

            if (!entry.bookUid || seen.has(entry.bookUid))
                continue;

            seen.add(entry.bookUid);
            result.push(entry);
        }

        return result;
    }

    normalizeUser(item, fallback = {}) {
        const now = this.nowIso();
        const normalized = Object.assign({}, fallback, item);
        normalized.id = String(normalized.id || '').trim() || this.makeId();
        normalized.name = this.validateUserName(normalized.name || fallback.name || 'Пользователь');
        normalized.login = this.validateLogin(normalized.login || '');
        normalized.passwordHash = String(normalized.passwordHash || '').trim();
        if (normalized.blocked !== true || normalized.isAdmin || normalized.id === 'default' && !normalized.login && !normalized.passwordHash)
            delete normalized.blocked;
        if (normalized.profileTotp != null) normalized.profileTotp = profileTotp.normalize(normalized.profileTotp);
        const devices = trustedDevices.active(normalized.profileTrustedDevices);
        if (!normalized.blocked && normalized.profileTotp && normalized.login && normalized.passwordHash && devices.length)
            normalized.profileTrustedDevices = devices;
        else delete normalized.profileTrustedDevices;
        if (normalized.otpRequired !== true) delete normalized.otpRequired;
        normalized.emailTo = String(normalized.emailTo || '').trim();
        normalized.telegramChatId = String(normalized.telegramChatId || '').trim();
        normalized.telegramBotId = /^\d{1,20}$/.test(String(normalized.telegramBotId || '')) ? String(normalized.telegramBotId) : '';
        normalized.telegramBotChatId = /^\d{1,20}$/.test(String(normalized.telegramBotChatId || '')) ? String(normalized.telegramBotChatId) : '';
        normalized.telegramBotLinkedAt = String(normalized.telegramBotLinkedAt || '').slice(0, 40);
        normalized.telegramBotAutoLinked = normalized.telegramBotAutoLinked === true;
        normalized.telegramBotBlocked = normalized.telegramBotBlocked === true;
        normalized.telegramDigest = normalized.telegramDigest === true;
        normalized.telegramDigestAt = String(normalized.telegramDigestAt || '').slice(0, 40);
        normalized.telegramDigestSeen = (Array.isArray(normalized.telegramDigestSeen) ? normalized.telegramDigestSeen : [])
            .filter(uid => typeof uid === 'string' && uid.length <= 512).slice(-1000);
        normalized.defaultDownloadFormat = bookFormats.normalize(normalized.defaultDownloadFormat);
        normalized.defaultEmailFormat = bookFormats.preference(normalized, 'email');
        normalized.defaultTelegramFormat = bookFormats.preference(normalized, 'telegram');
        normalized.defaultOpdsFormat = bookFormats.preference(normalized, 'opds');
        normalized.emailAsZip = normalized.emailAsZip === true;
        normalized.telegramAsZip = normalized.telegramAsZip === true;
        normalized.opdsEnabled = (normalized.opdsEnabled !== false);
        normalized.overviewShelfLayout = overviewShelves.normalize(normalized.overviewShelfLayout);
        normalized.uiPreferences = uiPreferences.normalize(normalized.uiPreferences);
        normalized.personalRecommendationsEnabled = normalized.personalRecommendationsEnabled !== false;
        normalized.opdsAuthEnabled = (normalized.opdsAuthEnabled === true);
        const appPasswordHash = String(normalized.opdsAppPasswordHash || '');
        if (normalized.opdsEnabled && (normalized.opdsAuthEnabled || normalized.profileTotp) && normalized.login && normalized.passwordHash
            && /^[a-f0-9]{64}$/.test(appPasswordHash)) normalized.opdsAppPasswordHash = appPasswordHash;
        else delete normalized.opdsAppPasswordHash;
        normalized.readerPreferences = this.normalizeReaderPreferences(normalized.readerPreferences);
        normalized.readerProgress = this.normalizeReaderProgress(normalized.readerProgress);
        normalized.audioProgress = this.normalizeAudioProgress(normalized.audioProgress);
        normalized.readerProgressGeneration = Math.max(0, parseInt(normalized.readerProgressGeneration, 10) || 0);
        normalized.readerProgressResetAt = String(normalized.readerProgressResetAt || '').trim();
        normalized.readerBookmarks = this.normalizeReaderBookmarks(normalized.readerBookmarks);
        normalized.discoveryPreferences = this.normalizeDiscoveryPreferences(normalized.discoveryPreferences);
        normalized.libraryFollows = require('../../shared/LibraryFollows').normalize(normalized.libraryFollows);
        normalized.isAdmin = !!normalized.isAdmin;
        normalized.genreFilter = profileGenreFilter.normalizeFilter(normalized.genreFilter, {isAdmin: normalized.isAdmin});
        normalized.createdAt = normalized.createdAt || now;
        normalized.updatedAt = normalized.updatedAt || now;
        return normalized;
    }

    normalizeList(item, defaultUserId) {
        const now = this.nowIso();
        const normalized = Object.assign({}, item);
        normalized.id = String(normalized.id || '').trim() || this.makeId();
        normalized.userId = String(normalized.userId || defaultUserId || '').trim();
        normalized.name = this.validateName(normalized.name);
        normalized.visibility = this.normalizeVisibility(normalized.visibility);
        normalized.createdAt = normalized.createdAt || now;
        normalized.updatedAt = normalized.updatedAt || now;
        normalized.books = this.normalizeEntries(normalized.books);
        normalized.filters = require('./SmartShelf').normalize(normalized.filters);
        normalized.opds = require('./opds/ShelfOptions').normalize(normalized.opds);
        return normalized;
    }

    normalizeData(data) {
        const defaultUser = this.makeDefaultUser();
        const source = Object.assign({version: 5, users: [], lists: [], sharedDiscoveryConfig: {}, metadataOverrides: {}}, data || {});
        let users = [];

        if (Array.isArray(source.users) && source.users.length) {
            for (const item of source.users) {
                try {
                    users.push(this.normalizeUser(item, defaultUser));
                } catch (e) {
                    // ignore malformed user rows
                }
            }
        }

        if (!users.length) {
            users = [defaultUser];
        }

        const seenUserIds = new Set();
        users = users.filter((item) => {
            if (!item.id || seenUserIds.has(item.id))
                return false;
            seenUserIds.add(item.id);
            return true;
        });

        const defaultUserId = users[0].id;
        const lists = [];
        for (const item of (Array.isArray(source.lists) ? source.lists : [])) {
            try {
                const normalized = this.normalizeList(item, defaultUserId);
                if (!seenUserIds.has(normalized.userId))
                    normalized.userId = defaultUserId;
                lists.push(normalized);
            } catch (e) {
                // ignore malformed lists
            }
        }

        for (const user of users) {
            if (user.overviewShelfIds === undefined) continue;
            const ownedIds = new Set(lists.filter(item => item.userId === user.id).map(item => item.id));
            user.overviewShelfIds = overviewShelfIds(user.overviewShelfIds, ownedIds);
        }
        return {
            version: 5,
            users,
            lists,
            profileAuthPolicy: profileAuthPolicy.normalize(source.profileAuthPolicy),
            genreFilterPresets: profileGenreFilter.normalizePresets(source.genreFilterPresets),
            sharedDiscoveryConfig: this.normalizeSharedDiscoveryConfig(source.sharedDiscoveryConfig),
            metadataOverrides: this.normalizeMetadataOverrides(source.metadataOverrides),
        };
    }

    async applyAdminBootstrap(data) {
        const source = this.normalizeData(data);
        const users = [...source.users];
        let changed = false;

        const adminTemplate = this.makeAdminUser();
        let admin = users.find((item) => item.isAdmin) || users.find((item) => item.id === adminTemplate.id) || null;

        if (!admin) {
            adminTemplate.passwordHash = await profilePassword.hash(this.adminPassword());
            users.unshift(adminTemplate);
            changed = true;
        } else {
            if (!admin.isAdmin) {
                admin.isAdmin = true;
                delete admin.blocked;
                changed = true;
            }

            if (!admin.login) {
                admin.login = adminTemplate.login;
                changed = true;
            }

            const duplicate = users.find((item) => item.id !== admin.id && item.login === adminTemplate.login);
            if (duplicate && this.config.resetAdminPassword)
                throw new Error(`Admin login "${adminTemplate.login}" already used by another profile`);

            if (!admin.passwordHash || this.config.resetAdminPassword) {
                admin.login = adminTemplate.login;
                admin.passwordHash = await profilePassword.hash(this.adminPassword());
                if (this.config.resetAdminPassword) {
                    delete admin.profileTotp;
                    delete admin.profileTrustedDevices;
                    delete admin.otpRequired;
                    source.profileAuthPolicy.otpRequired = false;
                    delete admin.opdsAppPasswordHash;
                }
                admin.updatedAt = this.nowIso();
                changed = true;
            }

            if (admin.opdsEnabled !== false) {
                admin.opdsEnabled = false;
                changed = true;
            }

            if (admin.opdsAuthEnabled !== false) {
                admin.opdsAuthEnabled = false;
                changed = true;
            }
        }

        const adminIndex = users.findIndex((item) => item.id === adminTemplate.id || item.isAdmin);
        if (adminIndex > 0) {
            const [adminUser] = users.splice(adminIndex, 1);
            users.unshift(adminUser);
            changed = true;
        }

        return {
            data: {
                version: 5,
                users,
                lists: source.lists,
                profileAuthPolicy: source.profileAuthPolicy,
                genreFilterPresets: source.genreFilterPresets,
                sharedDiscoveryConfig: source.sharedDiscoveryConfig,
                metadataOverrides: source.metadataOverrides,
            },
            changed,
        };
    }

    // Parsing and normalizing the whole file costs tens of milliseconds on a few MB of reading
    // state, and nearly every request loads it. Reuse the last result while the file is unchanged;
    // a write anywhere (atomic rename) changes its inode. Callers get a copy they may mutate.
    async load() {
        return structuredClone(await this.loadSnapshot());
    }

    // Internal immutable snapshot. Public readers return copies; a single-user
    // read must not clone every other profile's reading history.
    async loadSnapshot(adminStamp) {
        await this.ensureData();
        const stat = await fs.stat(this.file);
        const stamp = `${stat.ino}:${stat.size}:${stat.mtimeMs}`;
        const journalStamp = await progressJournal.stamp(this.progressFile);
        if (this.loaded?.bootstrapped && this.loaded.stamp === stamp
            && this.loaded.journal.stamp === journalStamp && !this.config.resetAdminPassword)
            return this.loaded.data;
        this.loaded = null;
        let raw = null;
        let reset = false;
        // A read error (EMFILE, EACCES, EIO) is not a broken file: let it fail this request
        // instead of replacing every profile with an empty store.
        const text = await fs.readFile(this.file, 'utf8');
        try {
            const normalized = String(text || '').trim();
            if (!normalized)
                throw new Error('reading-lists.json is empty');
            raw = JSON.parse(normalized);
        } catch (e) {
            await this.backupBrokenStore(e);
            raw = this.makeDefaultData();
            await this.save(raw);
            reset = true;
        }

        const checkpoint = raw?.[progressJournal.checkpointField];
        const journal = await progressJournal.replay(this.progressFile, checkpoint, raw, journalStamp);
        if (journalStamp && !journal.offset) journal.stamp = await this.clearObsoleteProgressJournal();
        const assetsChanged = await this.assets.externalize(raw);
        const adminReady = !reset && adminStamp && adminStamp === await progressJournal.stamp(this.file);
        const {data, changed} = adminReady ? {data:this.normalizeData(raw),changed:false} : await this.applyAdminBootstrap(raw);
        if (changed || assetsChanged)
            await this.writeData(data);
        this.updateCachedProfileAuthPolicy(data.profileAuthPolicy);
        this.config.resetAdminPassword = false;
        // After a write the stamp read above is stale: the next load reads the file again.
        if (!changed && !assetsChanged && !reset)
            this.loaded = {stamp, data, checkpoint, journal, bootstrapped: !!journal.offset || journal.stamp === null};
        return this.loaded?.data || data;
    }

    async backupBrokenStore(error = null) {
        if (!await fs.pathExists(this.file))
            return;

        const stamp = new Date().toISOString().replace(/[:.]/g, '-');
        const backupFile = `${this.file}.broken-${stamp}`;
        try {
            await fs.copy(this.file, backupFile, {overwrite: false});
        } catch (copyError) {
            try {
                await fs.copy(this.file, `${backupFile}-${crypto.randomBytes(3).toString('hex')}`, {overwrite: false});
            } catch (e) {
                // Keep loading usable even if the broken file cannot be backed up.
            }
        }

        if (error && error.message)
            await fs.writeFile(`${backupFile}.error.txt`, String(error.stack || error.message));
    }

    async save(data, options = {}) {
        const out = this.normalizeData(data);
        await this.assets.externalize(out);
        await this.writeData(out, options);
        // Mutators return their own objects, including canonical asset URLs.
        for (const user of Array.isArray(data?.users) ? data.users : []) {
            const saved = out.users.find(item => item.id === user.id);
            if (!saved || !user.readerPreferences) continue;
            user.readerPreferences.backgroundImage = saved.readerPreferences.backgroundImage;
            if (user.readerPreferences.einkProfile && saved.readerPreferences.einkProfile)
                user.readerPreferences.einkProfile.backgroundImage = saved.readerPreferences.einkProfile.backgroundImage;
        }
    }

    async writeData(data, options = {}) {
        const snapshot = structuredClone(data);
        await this.assets.externalize(snapshot);
        const prepare = async() => {
            if (options && options.rebaseProgressGeneration === true)
                return await this.rebaseReaderProgressGeneration(snapshot);
            return await this.preserveReaderProgressResetState(snapshot);
        };
        return await this.writeDataNow(await prepare());
    }

    async rebaseReaderProgressGeneration(data) {
        let current = null;
        if (await fs.pathExists(this.file)) {
            try {
                current = await this.currentPersistedData();
            } catch (e) {
                current = null;
            }
        }

        const currentUsers = Array.isArray(current && current.users) ? current.users : [];
        const targetUsers = Array.isArray(data && data.users) ? data.users : [];
        const resetAt = this.nowIso();
        for (const target of targetUsers) {
            const source = currentUsers.find((item) => String(item && item.id || '') === String(target && target.id || ''));
            const sourceGeneration = Math.max(0, parseInt(source && source.readerProgressGeneration, 10) || 0);
            const targetGeneration = Math.max(0, parseInt(target && target.readerProgressGeneration, 10) || 0);
            const generation = Math.max(sourceGeneration, targetGeneration) + 1;
            target.readerProgressGeneration = generation;
            target.readerProgressResetAt = resetAt;
            target.readerProgress = Object.fromEntries(
                Object.entries(this.normalizeReaderProgress(target.readerProgress))
                    .map(([bookUid, row]) => [bookUid, Object.assign({}, row, {generation})])
            );
        }

        return data;
    }

    async preserveReaderProgressResetState(data) {
        if (!await fs.pathExists(this.file))
            return data;

        let current;
        try {
            current = await this.currentPersistedData();
        } catch (e) {
            return data;
        }

        const currentUsers = Array.isArray(current && current.users) ? current.users : [];
        const targetUsers = Array.isArray(data && data.users) ? data.users : [];
        for (const target of targetUsers) {
            const source = currentUsers.find((item) => String(item && item.id || '') === String(target && target.id || ''));
            if (!source)
                continue;

            const sourceGeneration = Math.max(0, parseInt(source.readerProgressGeneration, 10) || 0);
            const targetGeneration = Math.max(0, parseInt(target.readerProgressGeneration, 10) || 0);
            if (sourceGeneration > targetGeneration) {
                const sourceProgress = this.normalizeReaderProgress(source.readerProgress);
                const targetProgress = this.normalizeReaderProgress(target.readerProgress);
                target.readerProgressGeneration = sourceGeneration;
                target.readerProgressResetAt = String(source.readerProgressResetAt || '').trim();
                target.readerProgress = Object.assign(
                    {},
                    Object.fromEntries(Object.entries(sourceProgress).filter(([, row]) => row.generation >= sourceGeneration)),
                    Object.fromEntries(Object.entries(targetProgress).filter(([, row]) => row.generation >= sourceGeneration)),
                );
                continue;
            }

            target.readerProgressGeneration = targetGeneration;
            target.readerProgress = Object.fromEntries(
                Object.entries(this.normalizeReaderProgress(target.readerProgress))
                    .filter(([, row]) => row.generation >= targetGeneration)
            );
            if (sourceGeneration === targetGeneration) {
                const sourceResetTime = Date.parse(String(source.readerProgressResetAt || '').trim());
                const targetResetTime = Date.parse(String(target.readerProgressResetAt || '').trim());
                if (Number.isFinite(sourceResetTime) && (!Number.isFinite(targetResetTime) || sourceResetTime > targetResetTime))
                    target.readerProgressResetAt = String(source.readerProgressResetAt || '').trim();
            }
        }

        return data;
    }

    async withProgressMutation(task) {
        return await task();
    }

    async writeDataNow(data) {
        const checkpoint = crypto.randomBytes(16).toString('hex');
        await progressJournal.writeSnapshot(this.file,this.progressFile,JSON.stringify({...data,[progressJournal.checkpointField]:checkpoint},null,2));
        const journalStamp = await this.clearObsoleteProgressJournal();
        const stat = await fs.stat(this.file);
        const admin = data.users?.find(user => user.isAdmin || user.id === 'admin');
        const bootstrapped = !!(admin?.isAdmin && admin.login && admin.passwordHash
            && admin.opdsEnabled === false && admin.opdsAuthEnabled === false && data.users[0] === admin);
        this.loaded = {stamp:`${stat.ino}:${stat.size}:${stat.mtimeMs}`, data:structuredClone(data), checkpoint,
            journal: {stamp: journalStamp, offset: 0}, bootstrapped: bootstrapped && journalStamp === null};
        this.updateCachedProfileAuthPolicy(data.profileAuthPolicy);
        // Only scan assets when the reference set changes, never on each page turn.
        await this.assets.prune(data).catch(error => logWarning(`Reader background cleanup: ${error.message}`));
    }

    async clearObsoleteProgressJournal() {
        try {
            await progressJournal.clear(this.progressFile);
            return null;
        } catch (error) {
            logWarning(`Reader progress journal cleanup: ${error.message}`);
            return await progressJournal.stamp(this.progressFile);
        }
    }

    async currentPersistedData() {
        const stat = await fs.stat(this.file);
        const journalStamp = await progressJournal.stamp(this.progressFile);
        if (this.loaded?.stamp === `${stat.ino}:${stat.size}:${stat.mtimeMs}` && this.loaded.journal.stamp === journalStamp)
            return this.loaded.data;
        const data = JSON.parse(await fs.readFile(this.file, 'utf8'));
        await progressJournal.replay(this.progressFile, data?.[progressJournal.checkpointField], data, journalStamp);
        return data;
    }

    async exportSnapshot() {
        const data = await this.load();
        for (const user of data.users) {
            delete user.profileTrustedDevices;
            user.readerPreferences = await this.assets.inlinePreferences(user.id, user.readerPreferences);
        }
        return data;
    }

    async getSharedDiscoveryConfig() {
        const data = await this.loadSnapshot();
        return this.normalizeSharedDiscoveryConfig(data.sharedDiscoveryConfig);
    }

    async updateSharedDiscoveryConfig(patch = {}) {
        const data = await this.load();
        data.sharedDiscoveryConfig = this.normalizeSharedDiscoveryConfig(Object.assign({}, data.sharedDiscoveryConfig || {}, patch || {}));
        await this.save(data);
        return data.sharedDiscoveryConfig;
    }

    async getMetadataOverrides() {
        const data = await this.loadSnapshot();
        return this.normalizeMetadataOverrides(data.metadataOverrides);
    }

    async updateMetadataOverride(bookUid = '', patch = {}) {
        const uid = this.normalizeBookUid(bookUid);
        if (!uid)
            throw new Error('Не указан идентификатор книги');

        const data = await this.load();
        const normalized = this.normalizeMetadataPatch(patch || {});
        if (!Object.keys(normalized).length)
            throw new Error('Не указаны данные для сохранения');

        data.metadataOverrides = this.normalizeMetadataOverrides(data.metadataOverrides);
        data.metadataOverrides[uid] = Object.assign({}, data.metadataOverrides[uid] || {}, normalized, {
            updatedAt: this.nowIso(),
        });
        await this.save(data);
        return data.metadataOverrides[uid];
    }

    async resolveUser(userId = '', options = {}) {
        const data = await this.load();
        return {data, user: this.findUser(data.users, userId, options)};
    }

    findUser(users, userId, {strict = false} = {}) {
        const normalizedUserId = String(userId || '').trim();
        const user = users.find((item) => item.id === normalizedUserId)
            || users.find((item) => item.login === normalizedUserId)
            || (!normalizedUserId || !strict ? users[0] : null);
        if (!user)
            throw new Error('Пользователь не найден');
        return user;
    }

    findProgressUser(users, userId) {
        // An authenticated caller passes a canonical profile ID. If the
        // profile disappeared, resolving its login or a default is unsafe.
        const user = userId ? users.find(item => item.id === userId) : this.findUser(users, '');
        if (!user) throw new Error('Пользователь не найден');
        return user;
    }

    ensureUniqueUserName(users, name, excludeId = '') {
        const duplicate = users.find((item) => item.id !== excludeId && item.name.toLowerCase() === name.toLowerCase());
        if (duplicate)
            throw new Error('Пользователь с таким именем уже существует');
    }

    ensureUniqueUserLogin(users, login, excludeId = '') {
        if (!login)
            return;

        const duplicate = users.find((item) => item.id !== excludeId && item.login === login);
        if (duplicate)
            throw new Error('Пользователь с таким логином уже существует');
    }

    async getUsers(currentUserId = '') {
        const {data, user} = await this.resolveUser(currentUserId);
        return {
            users: data.users,
            currentUser: user,
        };
    }

    async getUser(userId = '') {
        return structuredClone(this.findUser((await this.loadSnapshot()).users, userId));
    }

    async getUserIdentity(value = '', field = '') {
        const {users} = await this.loadSnapshot();
        const user = field ? users.find(item => item[field] === value) : this.findUser(users, value);
        if (!user) return null;
        const {id, login, passwordHash} = user;
        return {id, login, passwordHash, otpEnabled:!!user.profileTotp, blocked:user.blocked === true};
    }

    async getExactProfileIdentity(userId) {
        const {users} = await this.loadSnapshot();
        const profile = users.find(item => item.id === userId);
        if (!profile) return null;
        const {id, name, login, passwordHash} = profile;
        const isAdmin = !!profile.isAdmin;
        return {
            id,
            name,
            login,
            passwordHash,
            isAdmin,
            otpEnabled: !!profile.profileTotp,
            blocked: profile.blocked === true,
            genreFilter: profileGenreFilter.normalizeFilter(profile.genreFilter, {isAdmin}),
        };
    }

    async getProfileCredentials(value, byLogin = false) {
        const {users, profileAuthPolicy} = await this.loadSnapshot();
        const user = byLogin ? users.find(item => item.login === value) : users.find(item => item.id === value);
        if (!user) return null;
        const {id, login, passwordHash} = user;
        return {id, login, passwordHash, isAdmin:!!user.isAdmin, blocked:user.blocked === true, profileTotp:structuredClone(user.profileTotp),
            profileAuthPolicy, otpRequired:profileAuthPolicy.otpRequired || user.otpRequired === true,
            profileTrustedDevices:trustedDevices.active(user.profileTrustedDevices),
            opdsAppPasswordSet:!!user.opdsAppPasswordHash};
    }

    async updateProfileCredentials(userId, patch, authorize = () => {}) {
        const data = await this.load();
        const user = this.findProgressUser(data.users, userId);
        if (Object.hasOwn(patch, 'profileTotp')) {
            if (patch.profileTotp) user.profileTotp = patch.profileTotp;
            else {
                delete user.profileTotp;
                delete user.profileTrustedDevices;
            }
        }
        if (Object.hasOwn(patch, 'profileTrustedDevices')) user.profileTrustedDevices = patch.profileTrustedDevices;
        if (patch.passwordHash) user.passwordHash = patch.passwordHash;
        await authorize();
        await this.save(data);
    }

    async resetProfileTotp(adminId, targetUserId, adminTotp, authorize) {
        const data = await this.load();
        const admin = data.users.find(user => user.id === adminId && user.isAdmin);
        if (!admin || adminId === targetUserId) throw new Error('Только администратор может сбросить защиту другого профиля');
        const target = data.users.find(user => user.id === targetUserId);
        if (!target) throw new Error('Пользователь не найден');
        if (!target.profileTotp) throw new Error('У профиля не включена двухфакторная защита');

        if (adminTotp) admin.profileTotp = adminTotp;
        if (target.opdsEnabled && target.login && target.passwordHash) {
            target.opdsAuthEnabled = true;
            // The shared catalogue password can access non-TOTP profile scopes.
            if (this.config.opds?.password) target.opdsEnabled = false;
        }
        delete target.profileTotp;
        delete target.profileTrustedDevices;
        delete target.opdsAppPasswordHash;
        target.updatedAt = this.nowIso();
        await authorize();
        await this.save(data);
        return {userId:target.id, otpEnabled:false, otpRequired:target.otpRequired === true, opdsAppPasswordSet:false,
            opdsEnabled:target.opdsEnabled, opdsAuthEnabled:target.opdsAuthEnabled};
    }

    async setProfileTotpRequired(adminId, targetUserId, required, adminTotp, authorize) {
        const data = await this.load();
        const admin = data.users.find(user => user.id === adminId && user.isAdmin);
        if (!admin || adminId === targetUserId) throw new Error('Только администратор может изменить защиту другого профиля');
        const target = data.users.find(user => user.id === targetUserId);
        if (!target) throw new Error('Пользователь не найден');
        if (required && (!target.login || !target.passwordHash))
            throw new Error('Для обязательного OTP у профиля должны быть логин и пароль');

        const changed = (target.otpRequired === true) !== required;
        if (changed) {
            if (required) {
                target.otpRequired = true;
                delete target.profileTrustedDevices;
            } else delete target.otpRequired;
            target.updatedAt = this.nowIso();
        }
        if (adminTotp) admin.profileTotp = adminTotp;
        await authorize();
        if (changed || adminTotp) await this.save(data);
        return {userId:target.id, otpRequired:required, otpEnabled:!!target.profileTotp, changed};
    }

    async setProfileAuthPolicy(adminId, policy, adminTotp, authorize, isAnonymousUser) {
        const data = await this.load();
        const admin = data.users.find(user => user.id === adminId && user.isAdmin);
        if (!admin) throw new Error('Только администратор может изменить правила входа');
        const previous = data.profileAuthPolicy;
        const activatingOtp = policy.otpRequired && !previous.otpRequired;
        if (activatingOtp) {
            if (!admin.profileTotp) throw new Error('Сначала настройте OTP в своём профиле');
            const missingCredentials = data.users.filter(user => (!user.login || !user.passwordHash) && !isAnonymousUser(user));
            if (missingCredentials.length) throw new Error('Укажите логин и пароль для профилей: '
                + missingCredentials.slice(0, 5).map(user => user.name).join(', ')
                + (missingCredentials.length > 5 ? ` и ещё ${missingCredentials.length - 5}` : ''));
        }
        const trustChanged = policy.trustedBrowsersEnabled !== previous.trustedBrowsersEnabled
            || policy.trustedBrowserDays !== previous.trustedBrowserDays;
        if (trustChanged) {
            for (const user of data.users) delete user.profileTrustedDevices;
        }
        data.profileAuthPolicy = policy;
        if (adminTotp) admin.profileTotp = adminTotp;
        await authorize();
        await this.save(data);
        return {profileAuthPolicy:policy, activatingOtp};
    }

    async setUserBlocked(adminId, targetUserId, blocked, authorize) {
        const data = await this.load();
        if (!data.users.some(user => user.id === adminId && user.isAdmin && !user.blocked))
            throw new Error('Только администратор может управлять профилями');
        const target = data.users.find(user => user.id === targetUserId);
        if (!target) throw new Error('Пользователь не найден');
        if (target.id === adminId) throw new Error('Нельзя заблокировать собственный профиль');
        if (target.isAdmin || target.id === 'default' && !target.login && !target.passwordHash)
            throw new Error('Этот профиль нельзя заблокировать');
        const changed = (target.blocked === true) !== blocked;
        await authorize();
        if (changed) {
            if (blocked) {
                target.blocked = true;
                delete target.profileTrustedDevices;
            } else delete target.blocked;
            target.updatedAt = this.nowIso();
            await this.save(data);
        }
        return {userId:target.id, blocked, changed};
    }

    async setUserGenreFilter(adminId, targetUserId, genreFilter) {
        const data = await this.load();
        if (!data.users.some(user => user.id === adminId && user.isAdmin && !user.blocked))
            throw new Error('Только администратор может управлять профилями');
        const target = data.users.find(user => user.id === targetUserId);
        if (!target)
            throw new Error('Пользователь не найден');
        target.genreFilter = profileGenreFilter.normalizeFilter(genreFilter, {strict: true, isAdmin: !!target.isAdmin});
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target;
    }

    async getGenreFilterPresets() {
        const data = await this.loadSnapshot();
        return structuredClone(Array.isArray(data.genreFilterPresets) ? data.genreFilterPresets : []);
    }

    async saveGenreFilterPreset(adminId, presetInput) {
        const data = await this.load();
        if (!data.users.some(user => user.id === adminId && user.isAdmin && !user.blocked))
            throw new Error('Только администратор может управлять профилями');
        const presets = profileGenreFilter.normalizePresets(data.genreFilterPresets);
        const existingIds = new Set(presets.map(item => item.id));
        const generateId = () => {
            let candidate = '';
            do {
                candidate = `preset-${crypto.randomBytes(8).toString('hex')}`;
            } while (existingIds.has(candidate));
            return candidate;
        };
        const preset = profileGenreFilter.normalizePreset(presetInput, {strict: true, generateId});
        const lowerName = preset.name.toLowerCase();
        if (presets.some(item => item.id !== preset.id && item.name.toLowerCase() === lowerName))
            throw new Error('Пресет с таким названием уже существует');
        const index = presets.findIndex(item => item.id === preset.id);
        if (index >= 0) {
            presets[index] = preset;
        } else {
            if (presets.length >= profileGenreFilter.MAX_PRESETS)
                throw new Error('Достигнуто максимальное количество пресетов');
            presets.push(preset);
        }
        data.genreFilterPresets = presets;
        await this.save(data);
        return {preset, genreFilterPresets: presets};
    }

    async deleteGenreFilterPreset(adminId, presetId) {
        const id = String(presetId || '').trim();
        if (!id)
            throw new Error('presetId is empty');
        const data = await this.load();
        if (!data.users.some(user => user.id === adminId && user.isAdmin && !user.blocked))
            throw new Error('Только администратор может управлять профилями');
        const presets = profileGenreFilter.normalizePresets(data.genreFilterPresets);
        const next = presets.filter(item => item.id !== id);
        if (next.length === presets.length)
            throw new Error('Пресет не найден');
        data.genreFilterPresets = next;
        await this.save(data);
        return {success: true, genreFilterPresets: next};
    }

    async findTelegramUser(botId, chatId) {
        botId=String(botId);chatId=String(chatId);
        if(!/^[1-9]\d{0,19}$/.test(botId)||!/^[1-9]\d{0,19}$/.test(chatId)||!Number.isSafeInteger(Number(chatId)))return null;
        const data = await this.load();
        const configured=data.users.filter(user=>user.telegramChatId===chatId && (user.id!=='default'||user.login));
        const linked=data.users.filter(user=>user.telegramBotId===botId&&user.telegramBotChatId===chatId&&user.telegramBotLinkedAt);
        if(linked.length) {
            const user=linked[0];
            return linked.length===1&&!user.blocked&&!user.telegramBotBlocked&&(!user.telegramBotAutoLinked||configured.length===1&&configured[0].id===user.id) ? user:null;
        }
        if(configured.length!==1||configured[0].blocked||configured[0].telegramBotBlocked||configured[0].telegramBotLinkedAt&&!configured[0].telegramBotAutoLinked)return null;
        // Persist once so digests and profile status use the same binding. The
        // serialized mutation rechecks uniqueness after concurrent profile edits.
        return this.changeTelegramBinding(configured[0].id,'auto-link',{botId,chatId});
    }

    async changeTelegramBinding(userId, operation, patch = {}) {
        const data = await this.load(), user = data.users.find(user => user.id === userId);
        if (!user || user.blocked || user.id === 'default' && !user.login) throw new Error('Личный профиль не найден');
        if (operation === 'link' || operation === 'auto-link') {
            const botId = String(patch.botId || ''), chatId = String(patch.chatId || '');
            if (!/^\d{1,20}$/.test(botId) || !/^\d{1,20}$/.test(chatId)) throw new Error('Некорректная привязка Telegram');
            if(operation==='auto-link') {
                const configured=data.users.filter(row=>row.telegramChatId===chatId&&(row.id!=='default'||row.login));
                if(configured.length!==1||configured[0].id!==userId||user.telegramBotBlocked)return null;
                if(user.telegramBotLinkedAt&&user.telegramBotId===botId&&user.telegramBotChatId===chatId)return user;
                if(user.telegramBotLinkedAt&&!user.telegramBotAutoLinked)return null;
                if(data.users.some(row=>row.id!==userId&&row.telegramBotId===botId&&row.telegramBotChatId===chatId&&row.telegramBotLinkedAt))return null;
            }
            const previous=data.users.filter(row=>row.id!==userId&&row.telegramBotId===botId&&row.telegramBotChatId===chatId);
            if(previous.some(row=>!row.telegramBotAutoLinked))
                throw new Error('Этот Telegram уже привязан к другому профилю. Сначала отключите прежнюю привязку');
            // A one-time link proves ownership of the Telegram account. A
            // configured address must not reserve someone else's chat forever.
            for(const row of previous) Object.assign(row,{telegramBotId:'',telegramBotChatId:'',telegramBotLinkedAt:'',
                telegramBotAutoLinked:false,telegramBotBlocked:true,telegramDigest:false,telegramDigestAt:'',telegramDigestSeen:[]});
            Object.assign(user, {telegramBotId: botId, telegramBotChatId: chatId, telegramChatId: chatId,
                telegramBotLinkedAt: this.nowIso(), telegramBotAutoLinked:operation==='auto-link',telegramBotBlocked:false,
                telegramDigest: false, telegramDigestAt: '', telegramDigestSeen: []});
        } else if (operation === 'unlink') {
            if (user.telegramChatId === user.telegramBotChatId) user.telegramChatId = '';
            Object.assign(user, {telegramBotId: '', telegramBotChatId: '', telegramBotLinkedAt: '', telegramBotAutoLinked:false,telegramBotBlocked:true,telegramDigest: false,
                telegramDigestAt: '', telegramDigestSeen: []});
        } else if (operation === 'digest') user.telegramDigest = patch.enabled === true;
        else if (operation === 'digest-sent') {
            if (user.telegramBotId !== String(patch.botId) || user.telegramBotChatId !== String(patch.chatId)) return null;
            user.telegramDigestAt = this.nowIso();
            user.telegramDigestSeen = [...new Set([...(user.telegramDigestSeen || []), ...(patch.uids || [])])].slice(-1000);
        } else throw new Error('Неизвестное действие Telegram');
        user.updatedAt = this.nowIso(); await this.save(data); return user;
    }

    async findUserByLogin(login = '') {
        const normalizedLogin = this.validateLogin(login);
        if (!normalizedLogin)
            return null;

        const data = await this.load();
        return data.users.find((item) => item.login === normalizedLogin) || null;
    }

    async getOpdsUsers() {
        const data = await this.load();
        const stats = new Map();

        for (const item of data.lists) {
            if (item.visibility !== 'opds')
                continue;

            const count = stats.get(item.userId) || 0;
            stats.set(item.userId, count + 1);
        }

        const progressCounts = new Map();
        for (const item of data.users) {
            const progressMap = (item && item.readerProgress && typeof(item.readerProgress) === 'object' ? item.readerProgress : {});
            const count = Object.values(progressMap).filter((progress) => progress && progress.hidden !== true).length;
            if (count)
                progressCounts.set(item.id, count);
        }

        return data.users
            .filter((item) => !item.blocked && item.opdsEnabled && (stats.has(item.id) || progressCounts.has(item.id)))
            .map((item) => ({
                id: item.id,
                publicId: item.login || item.id,
                name: item.name,
                opdsAuthEnabled: item.opdsAuthEnabled === true,
                opdsListCount: stats.get(item.id) || 0,
                opdsProgressCount: progressCounts.get(item.id) || 0,
            }))
            .sort((a, b) => a.name.localeCompare(b.name, 'ru'));
    }

    async getOpdsUser(publicId = '') {
        const normalized = String(publicId || '').trim();
        if (!normalized)
            return null;

        const data = await this.loadSnapshot();
        // Match resolveUser: an exact ID must win over another profile's login.
        const user = data.users.find((item) => item.id === normalized)
            || data.users.find((item) => item.login === normalized);
        if (!user || user.blocked || user.opdsEnabled === false)
            return null;

        return {...structuredClone(user), otpRequired:data.profileAuthPolicy.otpRequired || user.otpRequired === true};
    }

    async verifyOpdsPassword(publicId = '', login = '', password = '', {totpOnly = false} = {}) {
        const user = publicId || !totpOnly ? await this.getOpdsUser(publicId) : await this.findOpdsIdentity(login,password,{totpOnly:true});
        if (!publicId && totpOnly) return {user, authorized:!!user};
        if (totpOnly && !user?.profileTotp && !user?.otpRequired) return {user:null, authorized:false};
        if (!user || (user.opdsAuthEnabled !== true && !user.profileTotp && !user.otpRequired))
            return {user, authorized: true};
        return {user, requiresAuthentication:true, authorized:await this.verifyOpdsCredential(user,login,password)};
    }

    async findOpdsIdentity(login = '', password = '', {totpOnly = false} = {}) {
        const normalized = this.normalizeLogin(login);
        if (!normalized) return null;
        const user = (await this.loadSnapshot()).users.find(item => item.login === normalized);
        if (!user || user.blocked || user.opdsEnabled === false || (totpOnly ? !user.profileTotp : !(user.opdsAuthEnabled || user.profileTotp))) return null;
        return await this.verifyOpdsCredential(user,login,password) ? structuredClone(user) : null;
    }

    async verifyOpdsCredential(user, login, password) {
        if (user.blocked || !user.login || !user.passwordHash || this.normalizeLogin(login) !== user.login) return false;
        if ((this.profileAuthPolicy.otpRequired || user.otpRequired) && !user.profileTotp) return false;
        // App passwords contain 192 bits of randomness, so a SHA-256 digest
        // supports constant-time validation without a KDF on every book request.
        if (await profileOpdsPassword.verify(user.opdsAppPasswordHash,password)) return true;
        return user.profileTotp ? false : this.verifyUserPassword(user.id,password);
    }

    async manageOpdsAppPassword(userId, operation, {profileTotp, authorize} = {}) {
        const data = await this.load();
        const user = data.users.find(item => item.id === userId);
        if (!user || user.blocked) throw new Error('need_profile_login');
        if (operation === 'revoke-opds-password') {
            if (authorize) await authorize();
            if (user.opdsAppPasswordHash || profileTotp) {
                delete user.opdsAppPasswordHash;
                if (profileTotp) user.profileTotp = profileTotp;
                await this.save(data);
            }
            return {opdsAppPasswordSet:false};
        }
        if (operation !== 'create-opds-password') throw new Error('Неизвестное действие с паролем OPDS');
        if (user.opdsEnabled === false || (!user.opdsAuthEnabled && !user.profileTotp) || !user.login || !user.passwordHash)
            throw new Error('Включите авторизацию OPDS в настройках профиля');
        const issued = await profileOpdsPassword.issue();
        if (authorize) await authorize();
        if (profileTotp) user.profileTotp = profileTotp;
        user.opdsAppPasswordHash = issued.hash;
        await this.save(data);
        return {opdsAppPasswordSet:true, opdsAppPassword:issued.password};
    }

    async verifyUserPassword(userId, password) {
        const data = await this.loadSnapshot();
        const user = data.users.find(item => item.id === userId);
        if (!user || user.blocked || !user.passwordHash || !await profilePassword.verify(user.passwordHash, user.login, password))
            return false;
        if (!profilePassword.isLegacy(user.passwordHash)) return true;

        return withFileTransaction(this.file,async () => {
            const draft = await this.load();
            const current = draft.users.find(item => item.id === userId);
            if (!current || current.blocked || !current.passwordHash) return false;
            if ((current.passwordHash !== user.passwordHash || current.login !== user.login)
                && !await profilePassword.verify(current.passwordHash,current.login,password)) return false;
            if (profilePassword.isLegacy(current.passwordHash)) {
                current.passwordHash = await profilePassword.hash(password);
                await this.save(draft);
            }
            return true;
        });
    }

    async createUser(profile = {}) {
        const data = await this.load();
        const normalizedName = this.validateUserName(profile.name);
        this.ensureUniqueUserName(data.users, normalizedName);
        const normalizedLogin = this.validateLogin(profile.login);
        this.ensureUniqueUserLogin(data.users, normalizedLogin);

        const genreFilter = utilsHasProp(profile, 'genreFilter')
            ? profileGenreFilter.normalizeFilter(profile.genreFilter, {strict: true, isAdmin: false})
            : profileGenreFilter.emptyFilter();
        const user = this.normalizeUser({
            name: normalizedName,
            login: normalizedLogin,
            passwordHash: String(profile.passwordHash || '').trim(),
            emailTo: profile.emailTo,
            telegramChatId: profile.telegramChatId,
            defaultDownloadFormat: profile.defaultDownloadFormat,
            defaultEmailFormat: profile.defaultEmailFormat,
            defaultTelegramFormat: profile.defaultTelegramFormat,
            defaultOpdsFormat: profile.defaultOpdsFormat,
            emailAsZip: profile.emailAsZip,
            telegramAsZip: profile.telegramAsZip,
            opdsEnabled: profile.opdsEnabled,
            overviewShelfLayout: overviewShelves.normalize(profile.overviewShelfLayout),
            personalRecommendationsEnabled: profile.personalRecommendationsEnabled,
            opdsAuthEnabled: profile.opdsAuthEnabled,
            genreFilter,
            isAdmin: false,
        });
        if (data.profileAuthPolicy.otpRequired && (!user.login || !user.passwordHash))
            throw new Error('При обязательном OTP у профиля должны быть логин и пароль');
        if (user.opdsAuthEnabled && (!user.login || !user.passwordHash))
            throw new Error('Для OPDS-авторизации у профиля должен быть логин и пароль');
        this.checkTelegramChatOwner(data,user.id,user.telegramChatId);

        data.users.push(user);
        await this.save(data);
        return user;
    }

    async updateUser(userId, patch = {}, {isAdminActor = false} = {}) {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const nextName = this.validateUserName(utilsHasProp(patch, 'name') ? patch.name : target.name);
        const nextLogin = this.validateLogin(utilsHasProp(patch, 'login') ? patch.login : target.login);
        if (nextLogin !== target.login || (utilsHasProp(patch, 'passwordHash') && String(patch.passwordHash || '').trim() !== target.passwordHash)) {
            delete target.opdsAppPasswordHash;
            delete target.profileTrustedDevices;
        }
        if (nextLogin !== target.login && profilePassword.isLegacy(target.passwordHash)
            && (!String(patch.passwordHash || '').trim() || patch.passwordHash === target.passwordHash))
            throw new Error('Для смены логина укажите пароль заново');
        this.ensureUniqueUserName(data.users, nextName, target.id);
        this.ensureUniqueUserLogin(data.users, nextLogin, target.id);

        target.name = nextName;
        target.login = nextLogin;
        if (utilsHasProp(patch, 'passwordHash'))
            target.passwordHash = String(patch.passwordHash || '').trim();
        if (utilsHasProp(patch, 'emailTo'))
            target.emailTo = String(patch.emailTo || '').trim();
        if (utilsHasProp(patch, 'telegramChatId')) {
            const chatId=String(patch.telegramChatId || '').trim();
            if(chatId!==target.telegramChatId)this.checkTelegramChatOwner(data,target.id,chatId);
            if(chatId!==target.telegramChatId) Object.assign(target,{telegramBotId:'',telegramBotChatId:'',telegramBotLinkedAt:'',
                telegramBotAutoLinked:false,telegramBotBlocked:false,telegramDigest:false,telegramDigestAt:'',telegramDigestSeen:[]});
            target.telegramChatId = chatId;
        }
        if (utilsHasProp(patch, 'defaultDownloadFormat'))
            target.defaultDownloadFormat = bookFormats.normalize(patch.defaultDownloadFormat);
        for (const field of ['defaultEmailFormat', 'defaultTelegramFormat', 'defaultOpdsFormat']) {
            if (utilsHasProp(patch, field)) target[field] = bookFormats.normalize(patch[field]);
        }
        for (const field of ['emailAsZip', 'telegramAsZip']) {
            if (utilsHasProp(patch, field)) target[field] = patch[field] === true;
        }
        if (utilsHasProp(patch, 'opdsEnabled'))
            target.opdsEnabled = (patch.opdsEnabled !== false);
        if (utilsHasProp(patch, 'overviewShelfLayout'))
            target.overviewShelfLayout = overviewShelves.normalize(patch.overviewShelfLayout);
        if (utilsHasProp(patch, 'personalRecommendationsEnabled'))
            target.personalRecommendationsEnabled = patch.personalRecommendationsEnabled !== false;
        if (utilsHasProp(patch, 'opdsAuthEnabled'))
            target.opdsAuthEnabled = (patch.opdsAuthEnabled === true);
        if (!target.opdsEnabled || (utilsHasProp(patch, 'opdsAuthEnabled') && !target.opdsAuthEnabled))
            delete target.opdsAppPasswordHash;
        if (utilsHasProp(patch, 'readerPreferences'))
            target.readerPreferences = this.normalizeReaderPreferences(patch.readerPreferences);
        if (utilsHasProp(patch, 'genreFilter')) {
            if (!isAdminActor)
                throw new Error('Только администратор может изменять ограничение жанров');
            target.genreFilter = profileGenreFilter.normalizeFilter(patch.genreFilter, {strict: true, isAdmin: !!target.isAdmin});
        } else if (target.isAdmin) {
            target.genreFilter = profileGenreFilter.emptyFilter();
        }
        if (target.opdsAuthEnabled && (!target.login || !target.passwordHash))
            throw new Error('Для OPDS-авторизации у профиля должен быть логин и пароль');
        if ((data.profileAuthPolicy.otpRequired || target.otpRequired) && (!target.login || !target.passwordHash))
            throw new Error('Сначала снимите требование OTP для профиля');
        if (target.profileTotp && (!target.login || !target.passwordHash))
            throw new Error('Сначала отключите двухфакторную защиту профиля');
        target.updatedAt = this.nowIso();

        await this.save(data);
        return target;
    }

    checkTelegramChatOwner(data,userId,chatId) {
        if(this.config.telegramBotEnabled!==true||!/^[1-9]\d{0,19}$/.test(chatId))return;
        if(data.users.some(row=>row.id!==userId&&(row.telegramChatId===chatId||row.telegramBotChatId===chatId&&row.telegramBotLinkedAt)))
            throw new Error('Этот личный Chat ID уже используется другим профилем');
    }

    async getReaderState(userId = '', bookUid = '') {
        const user = structuredClone(this.findProgressUser((await this.loadSnapshot()).users, userId));
        const normalizedBookUid = this.normalizeBookUid(bookUid);
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        return {
            preferences: this.normalizeReaderPreferences(user.readerPreferences),
            progress: Object.assign({percent: 0, sectionId: '', pageIndex: 0, textOffset: -1, textSnippet: '', updatedAt: '', hidden: false}, user.readerProgress?.[normalizedBookUid] || {}),
            progressGeneration: Math.max(0, parseInt(user.readerProgressGeneration, 10) || 0),
            progressResetAt: String(user.readerProgressResetAt || '').trim(),
            bookmarks: (user.readerBookmarks && Array.isArray(user.readerBookmarks[normalizedBookUid]) ? user.readerBookmarks[normalizedBookUid] : []),
        };
    }

    async recordAdminNotification(title) {
        const data = await this.load();
        const event = {id:'security:'+crypto.randomUUID(), kind:'security',title,at:this.nowIso()};
        for (const user of data.users.filter(user => user.isAdmin && !user.blocked)) {
            const state = user.notificationInbox ||= {};
            state.events = [event,...(state.events || [])].slice(0,100);
        }
        await this.save(data);
    }

    async recordNotification(owner, event) {
        const data = await this.load();
        const user = data.users.find(u => u.id === owner && !u.blocked && !(u.id === 'default' && !u.isAdmin && !u.login && !u.passwordHash));
        if (!user) return;
        const inbox = user.notificationInbox ||= {};
        inbox.events = [{...event, at:this.nowIso()}, ...(inbox.events || []).filter(row => row.id !== event.id)].slice(0,100);
        await this.save(data);
    }

    async notifications(owner, request, signals, authorize) {
        const authorized = await authorize();
        const data = await this.load();
        const user = data.users.find(u => u.id === owner && !u.blocked);
        if (!user || authorized.id !== owner) throw Error('need_profile_login');
        const admin = !!authorized.isAdmin && !!user.isAdmin;
        const operation = request.action === 'get-notifications' ? 'list' : request.operation;
        const payload = request.payload || {};
        const recipients = admin ? data.users.filter(u => !u.blocked && !(u.id === 'default' && !u.isAdmin && !u.login && !u.passwordHash)) : [];
        if (operation === 'announce') {
            if (!admin) throw Error('Требуются права администратора');
            const body = typeof payload.body === 'string' && payload.body.trim();
            if (!body || body.length > 1000) throw Error('Введите сообщение до 1000 символов');
            const targets = recipients.filter(u => payload.recipient === '*' || u.id === payload.recipient);
            if (!targets.length) throw Error('Получатель не найден');
            const event = {id:'announcement:'+crypto.randomUUID(),kind:'announcement',title:'Сообщение администратора', body,at:this.nowIso()};
            for (const target of targets) {
                const state = target.notificationInbox ||= {};
                state.events = [event,...(state.events || [])].slice(0,100);
            }
        } else if (!['list','settings','seen'].includes(operation)) throw Error('Неизвестное действие с уведомлениями');
        const {state,view} = require('../../shared/NotificationInbox')({
            stored:user.notificationInbox, earned:user.readingGoals?.earned, badges:require('../../shared/reading-goals.json').badges,
            signals,admin,summary:request.summary === true,operation:operation === 'announce' ? 'list' : operation,payload
        });
        if (operation !== 'list') {
            user.notificationInbox = state;
            await this.save(data);
        }
        if (admin && !request.summary) view.recipients = recipients.map(({id,name}) => ({id,name}));
        return view;
    }

    async getLibraryFollows(userId) {
        const user = (await this.loadSnapshot()).users.find(row => row.id === userId);
        if (!user) throw new Error('need_profile_login');
        const follows = user.libraryFollows || [];
        // A restored backup can reuse subscription IDs and revisions. Work out
        // the content key once for the immutable subscriptions in this snapshot.
        if (!this.libraryFollowKeys) this.libraryFollowKeys = new WeakMap();
        let cacheKey = this.libraryFollowKeys.get(follows);
        if (!cacheKey) {
            cacheKey = crypto.createHash('sha256').update(JSON.stringify(follows)).digest('hex');
            this.libraryFollowKeys.set(follows,cacheKey);
        }
        return {follows, cacheKey};
    }

    async changeLibraryFollow(userId, operation, patch = {}) {
        const {data, user} = await this.resolveUser(userId, {strict: true});
        const target = data.users.find(row => row.id === user.id);
        const normalize = require('../../shared/LibraryFollows').normalize;
        const follows = normalize(target.libraryFollows);
        if (operation === 'add') {
            if (!['author','series'].includes(patch.kind) || typeof patch.value !== 'string' || !patch.value.trim() || patch.value.length > 200)
                throw new Error('Некорректная подписка');
            if (follows.some(row => row.kind === patch.kind && row.value.toLowerCase() === patch.value.trim().toLowerCase())) return follows;
            if (follows.length >= 20) throw new Error('Можно добавить до 20 авторов и серий');
            follows.push({...patch,id:this.makeId(),createdAt:this.nowIso(),revision:1,newUids:[]});
        } else if (operation === 'seen-books') {
            const seen = new Set(patch.bookUids);
            let changed = false;
            for (const follow of follows) {
                const unread = follow.newUids.filter(uid => !seen.has(uid));
                if (unread.length === follow.newUids.length) continue;
                follow.newUids = unread;
                follow.revision++;
                changed = true;
            }
            if (!changed) return follows;
        } else {
            const index = follows.findIndex(row => row.id === patch.id);
            if (index < 0) return follows;
            if (operation === 'remove') follows.splice(index,1);
            else if (operation === 'seen') {follows[index].newUids = []; follows[index].revision++;}
            else if (operation === 'snapshot' && follows[index].revision === patch.revision) {
                const candidate = normalize([{...follows[index],knownUids:patch.knownUids,newUids:patch.newUids}])[0];
                if (JSON.stringify(candidate) === JSON.stringify(follows[index])) return follows;
                Object.assign(follows[index],{knownUids:patch.knownUids,newUids:patch.newUids,revision:patch.revision + 1});
            } else return follows;
        }
        target.libraryFollows = normalize(follows);
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.libraryFollows;
    }

    async updateUiPreferences(userId, patch, initialize) {
        const data = await this.load();
        const target = data.users.find(item => item.id === userId);
        if (!target) throw new Error('Пользователь не найден');
        const current = target.uiPreferences || {};
        if (initialize && Object.keys(current).length) return current;
        const changes = uiPreferences.normalize(patch);
        if (!Object.keys(changes).some(key => changes[key] !== current[key])) return current;
        target.uiPreferences = {...current, ...changes};
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.uiPreferences;
    }

    async updateReaderPreferences(userId = '', patch = {}) {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        target.readerPreferences = this.normalizeReaderPreferences(Object.assign({}, target.readerPreferences || {}, patch || {}));
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.readerPreferences;
    }

    async updateDiscoveryPreferences(userId = '', patch = {}) {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const current = this.normalizeDiscoveryPreferences(target.discoveryPreferences);
        let hiddenBooks = Array.from(current.hiddenBooks || []);
        const feedback = Object.assign({}, current.feedback || {});
        const events = Object.assign({}, current.events || {});
        const metrics = this.normalizeDiscoveryMetrics(current.metrics);
        let taste = Object.assign({}, current.taste || {});

        if (utilsHasProp(patch, 'taste')) {
            taste = this.normalizeDiscoveryPreferences({
                taste: Object.assign({}, taste, patch.taste || {}, {
                    completedAt: String(patch.taste && patch.taste.completedAt || taste.completedAt || this.nowIso()),
                    updatedAt: this.nowIso(),
                }),
            }).taste;
        }

        if (utilsHasProp(patch, 'tastePromptDismissedAt')) {
            taste = this.normalizeDiscoveryPreferences({
                taste: Object.assign({}, taste, {
                    promptDismissedAt: String(patch.tastePromptDismissedAt || this.nowIso()),
                }),
            }).taste;
        }

        if (utilsHasProp(patch, 'hiddenBooks'))
            hiddenBooks = this.normalizeDiscoveryPreferences({hiddenBooks: patch.hiddenBooks}).hiddenBooks;

        if (Array.isArray(patch.hiddenBooksAdd)) {
            const additions = this.normalizeDiscoveryPreferences({hiddenBooks: patch.hiddenBooksAdd}).hiddenBooks;
            hiddenBooks = Array.from(new Set(hiddenBooks.concat(additions)));
        }

        if (Array.isArray(patch.hiddenBooksRemove) && patch.hiddenBooksRemove.length) {
            const removals = new Set(this.normalizeDiscoveryPreferences({hiddenBooks: patch.hiddenBooksRemove}).hiddenBooks);
            hiddenBooks = hiddenBooks.filter((bookUid) => !removals.has(bookUid));
            removals.forEach(bookUid => delete feedback[bookUid]);
        }

        if (Array.isArray(patch.feedbackSet)) {
            const validFeedbackKinds = new Set([
                'more_like_this',
                'not_interested',
                'dislike_author',
                'dislike_genre',
                'already_read',
                'ignore_for_taste',
            ]);
            for (const item of patch.feedbackSet.slice(0, 200)) {
                const bookUid = this.normalizeBookUid(item && (item.bookUid || item._uid));
                const kind = String(item && item.kind || '').trim().toLowerCase();
                if (!bookUid || !validFeedbackKinds.has(kind))
                    continue;
                feedback[bookUid] = {kind, updatedAt: this.nowIso()};
                const shelfId = String(item && item.shelfId || 'similar-books').trim().toLowerCase().replace(/[^a-z0-9_-]+/g, '-').slice(0, 80) || 'similar-books';
                const incrementMetric = (key) => {
                    metrics.totals[key] = Math.min(1000000000, (metrics.totals[key] || 0) + 1);
                    const shelf = Object.assign({}, metrics.shelves[shelfId] || {});
                    shelf[key] = Math.min(1000000000, (shelf[key] || 0) + 1);
                    shelf.lastEventAt = this.nowIso();
                    metrics.shelves[shelfId] = shelf;
                };
                incrementMetric('feedback');
                incrementMetric(kind);
                if (kind === 'more_like_this' || kind === 'ignore_for_taste')
                    hiddenBooks = hiddenBooks.filter(hiddenBookUid => hiddenBookUid !== bookUid);
                else if (!hiddenBooks.includes(bookUid))
                    hiddenBooks.push(bookUid);
            }
        }

        if (Array.isArray(patch.feedbackRemove)) {
            for (const bookUid of patch.feedbackRemove.map(item => this.normalizeBookUid(item)).filter(Boolean))
                delete feedback[bookUid];
        }

        target.discoveryPreferences = this.normalizeDiscoveryPreferences({hiddenBooks, feedback, events, taste, metrics});
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.discoveryPreferences;
    }

    async recordDiscoveryEvents(userId = '', inputEvents = []) {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const preferences = this.normalizeDiscoveryPreferences(target.discoveryPreferences);
        const events = Object.assign({}, preferences.events || {});
        const metrics = this.normalizeDiscoveryMetrics(preferences.metrics);
        const validTypes = new Set(['impression', 'open', 'start', 'save', 'download']);
        const seen = new Set();
        let recorded = 0;

        for (const item of (Array.isArray(inputEvents) ? inputEvents.slice(0, 200) : [])) {
            const bookUid = this.normalizeBookUid(item && (item.bookUid || item._uid));
            const type = String(item && item.type || '').trim().toLowerCase();
            const shelfId = String(item && item.shelfId || 'unknown').trim().toLowerCase().replace(/[^a-z0-9_-]+/g, '-').slice(0, 80) || 'unknown';
            const eventKey = `${bookUid}:${type}:${shelfId}`;
            if (!bookUid || !validTypes.has(type) || seen.has(eventKey))
                continue;
            seen.add(eventKey);

            const now = this.nowIso();
            const row = Object.assign({
                impressionCount: 0,
                openCount: 0,
                startCount: 0,
                lastShownAt: '',
                lastOpenedAt: '',
                lastStartedAt: '',
                lastEventAt: '',
            }, events[bookUid] || {});
            if (type === 'impression') {
                row.impressionCount = Math.min(10000, row.impressionCount + 1);
                row.lastShownAt = now;
            } else if (type === 'open' || type === 'save') {
                row.openCount = Math.min(10000, row.openCount + 1);
                row.lastOpenedAt = now;
            } else if (type === 'start' || type === 'download') {
                row.startCount = Math.min(10000, row.startCount + 1);
                row.lastStartedAt = now;
            }
            row.lastEventAt = now;
            events[bookUid] = row;
            metrics.totals[type] = Math.min(1000000000, (metrics.totals[type] || 0) + 1);
            const shelf = Object.assign({}, metrics.shelves[shelfId] || {});
            shelf[type] = Math.min(1000000000, (shelf[type] || 0) + 1);
            shelf.lastEventAt = now;
            metrics.shelves[shelfId] = shelf;
            recorded++;
        }

        if (!recorded)
            return {recorded: 0};

        target.discoveryPreferences = this.normalizeDiscoveryPreferences({
            hiddenBooks: preferences.hiddenBooks,
            feedback: preferences.feedback,
            events,
            taste: preferences.taste,
            metrics,
        });
        target.updatedAt = this.nowIso();
        await this.save(data);
        return {recorded};
    }

    async getDiscoveryMetrics() {
        const data = await this.load();
        const result = this.normalizeDiscoveryMetrics();
        let profiles = 0;
        let configuredProfiles = 0;

        for (const user of (Array.isArray(data.users) ? data.users : [])) {
            const preferences = this.normalizeDiscoveryPreferences(user && user.discoveryPreferences);
            const metrics = preferences.metrics;
            const hasSignals = Object.values(metrics.totals).some(value => Number(value) > 0);
            if (hasSignals)
                profiles++;
            if (preferences.taste.completedAt || preferences.taste.genres.length || preferences.taste.authors.length || preferences.taste.languages.length)
                configuredProfiles++;

            for (const [key, value] of Object.entries(metrics.totals))
                result.totals[key] = Math.min(1000000000, (result.totals[key] || 0) + (Number(value) || 0));
            for (const [shelfId, row] of Object.entries(metrics.shelves)) {
                const target = Object.assign({}, result.shelves[shelfId] || {});
                for (const [key, value] of Object.entries(row)) {
                    if (key === 'lastEventAt') {
                        if (String(value || '').localeCompare(String(target.lastEventAt || '')) > 0)
                            target.lastEventAt = String(value || '');
                    } else {
                        target[key] = Math.min(1000000000, (target[key] || 0) + (Number(value) || 0));
                    }
                }
                result.shelves[shelfId] = target;
            }
        }

        const impressions = Math.max(0, Number(result.totals.impression) || 0);
        const rate = value => (impressions ? Number(((Number(value) || 0) / impressions).toFixed(4)) : 0);
        return Object.assign(result, {
            profiles,
            configuredProfiles,
            rates: {
                ctr: rate(result.totals.open),
                start: rate(result.totals.start),
                save: rate(result.totals.save),
                negativeFeedback: rate(
                    (result.totals.not_interested || 0)
                    + (result.totals.dislike_author || 0)
                    + (result.totals.dislike_genre || 0)
                ),
            },
        });
    }

    async updateReaderProgress(userId = '', bookUid = '', patch = {}) {
        return await this.withProgressMutation(
            async() => await this.updateReaderProgressNow(userId, bookUid, patch)
        );
    }

    async updateReaderProgressNow(userId = '', bookUid = '', patch = {}) {
        const data = await this.loadSnapshot();
        const target = this.findProgressUser(data.users, userId);

        const normalizedBookUid = boundedProgressField(bookUid, 'bookUid');
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        const current = Object.hasOwn(target.readerProgress || {}, normalizedBookUid)
            ? target.readerProgress[normalizedBookUid] : {};
        if (current.relinkedTo)
            return {...current, conflict: true};
        const percent = Number(utilsHasProp(patch, 'percent') ? patch.percent : current.percent);
        const sectionId = utilsHasProp(patch, 'sectionId') ? boundedProgressField(patch.sectionId, 'sectionId') : current.sectionId || '';
        const pageIndex = Number(utilsHasProp(patch, 'pageIndex') ? patch.pageIndex : current.pageIndex);
        const textOffset = Number(utilsHasProp(patch, 'textOffset') ? patch.textOffset : current.textOffset);
        const textSnippet = String(utilsHasProp(patch, 'textSnippet') ? patch.textSnippet : current.textSnippet || '').trim().slice(0, 240);
        const hidden = (utilsHasProp(patch, 'hidden') ? patch.hidden === true : current.hidden === true);
        const patchUpdatedAt = boundedProgressField(utilsHasProp(patch, 'updatedAt') ? patch.updatedAt : '', 'updatedAt');
        const currentUpdatedAt = String(current.updatedAt || '').trim();
        const patchTime = Date.parse(patchUpdatedAt);
        const currentTime = Date.parse(currentUpdatedAt);
        const generation = Math.max(0, parseInt(target.readerProgressGeneration, 10) || 0);
        const explicitHiddenPatch = utilsHasProp(patch, 'hidden') && !patchUpdatedAt;
        const patchGeneration = utilsHasProp(patch, 'generation')
            ? Math.max(0, parseInt(patch.generation, 10) || 0)
            : (explicitHiddenPatch ? generation : 0);
        const resetAt = String(target.readerProgressResetAt || '').trim();
        const revision = Number(current.revision) || 0;
        const checksRevision = utilsHasProp(patch,'baseRevision');
        const policy = {
            generation, requestedGeneration:patchGeneration,
            currentGeneration:Object.keys(current).length ? Math.max(0,parseInt(current.generation,10) || 0) : null,
            revision, checksRevision, requestedRevision:checksRevision ? Number(patch.baseRevision) : null,
            requestedTime:patchTime, currentTime, force:patch.force === true,
        };
        const progress = {
            percent: Number.isFinite(percent) ? Math.max(0, Math.min(1, percent)) : 0,
            sectionId,
            pageIndex: Number.isFinite(pageIndex) ? Math.max(0, Math.round(pageIndex)) : 0,
            textOffset: Number.isFinite(textOffset) ? Math.max(-1, Math.round(textOffset)) : -1,
            textSnippet,
            updatedAt: patchUpdatedAt || this.nowIso(),
            hidden,
            generation,
            revision: revision + 1,
            ...this.extractSavedBookMeta(patch, current),
        };
        const updatedAt = this.nowIso();
        const line = Buffer.from(JSON.stringify([target.id, normalizedBookUid, progress, updatedAt]) + '\n');
        const snapshot = this.loaded;
        const existingBytes = snapshot?.journal.offset || Buffer.byteLength(snapshot?.checkpoint || '') + 1;
        const record = snapshot?.checkpoint && existingBytes + line.length <= progressJournal.maxBytes
            ? {checkpoint:snapshot.checkpoint,journal:snapshot.journal,line} : null;
        const result = await progressJournal.update(this.progressFile,policy,record);
        if (result.state==='generationMismatch') return {...current,generationMismatch:true};
        if (result.state==='conflict') return {...current,revision,conflict:true};
        if (result.state==='keep') return {...current};
        if (result.state==='reset') return {percent:0,sectionId:'',pageIndex:0,textOffset:-1,textSnippet:'',
            updatedAt:resetAt,hidden:false,reset:true,resetAt,generation};
        if (result.state!=='advance') throw new Error('Unexpected reader progress decision');
        if (!record) {
            const next = structuredClone(data);
            progressJournal.applyProgress(this.findProgressUser(next.users, target.id), normalizedBookUid, progress, updatedAt);
            await this.save(next);
        } else {
            if (!result.journal) throw new Error('Reader progress was not written');
            snapshot.journal = result.journal;
            progressJournal.applyProgress(target, normalizedBookUid, progress, updatedAt);
        }
        return {...progress};
    }

    relinkReadingGoals(user, sourceUid, targetUid) {
        const goals = user && user.readingGoals;
        if (!goals || typeof goals !== 'object')
            return;
        const replaceArray = arr => {
            if (!Array.isArray(arr) || !arr.includes(sourceUid))
                return;
            const seen = new Set();
            const next = [];
            for (const uid of arr) {
                const value = uid === sourceUid ? targetUid : uid;
                if (!seen.has(value)) {
                    seen.add(value);
                    next.push(value);
                }
            }
            arr.splice(0, arr.length, ...next);
        };
        if (goals.history && typeof goals.history === 'object' && Object.hasOwn(goals.history, sourceUid)) {
            const src = goals.history[sourceUid];
            delete goals.history[sourceUid];
            if (src && typeof src === 'object') {
                const dst = (goals.history[targetUid] && typeof goals.history[targetUid] === 'object')
                    ? goals.history[targetUid] : (goals.history[targetUid] = {});
                if (Number.isFinite(Number(src.first))) {
                    const prev = Number(dst.first);
                    dst.first = Number.isFinite(prev) && prev > 0 ? Math.min(prev, Number(src.first)) : Number(src.first);
                }
                for (const key of ['reread', 'reopened', 'again', 'chapter', 'yearChecked']) {
                    if (Number.isFinite(Number(src[key]))) {
                        const prev = Number(dst[key]);
                        dst[key] = Number.isFinite(prev) ? Math.max(prev, Number(src[key])) : Number(src[key]);
                    }
                }
                if (!dst.publicationYear && src.publicationYear)
                    dst.publicationYear = src.publicationYear;
            }
        }
        if (goals.activity && typeof goals.activity === 'object' && Object.hasOwn(goals.activity, sourceUid)) {
            const src = goals.activity[sourceUid];
            delete goals.activity[sourceUid];
            if (src && typeof src === 'object') {
                const dst = (goals.activity[targetUid] && typeof goals.activity[targetUid] === 'object')
                    ? goals.activity[targetUid] : (goals.activity[targetUid] = {});
                for (const mode of ['text', 'audio']) {
                    if (!Array.isArray(src[mode])) continue;
                    const pairs = [...(Array.isArray(dst[mode]) ? dst[mode] : []), ...src[mode]]
                        .filter(pair => Array.isArray(pair) && pair.length >= 2)
                        .map(([s, e]) => [Number(s), Number(e)])
                        .filter(([s, e]) => Number.isFinite(s) && Number.isFinite(e))
                        .sort((a, b) => a[0] - b[0]);
                    const merged = [];
                    for (const [s, e] of pairs) {
                        if (merged.length && s <= merged[merged.length - 1][1])
                            merged[merged.length - 1][1] = Math.max(merged[merged.length - 1][1], e);
                        else
                            merged.push([s, e]);
                    }
                    dst[mode] = merged;
                }
            }
        }
        if (goals.waiting && typeof goals.waiting === 'object' && Object.hasOwn(goals.waiting, sourceUid)) {
            const src = goals.waiting[sourceUid];
            delete goals.waiting[sourceUid];
            if (!Object.hasOwn(goals.waiting, targetUid))
                goals.waiting[targetUid] = src;
        }
        if (goals.goals && typeof goals.goals === 'object') {
            for (const goal of Object.values(goals.goals)) {
                if (!goal || typeof goal !== 'object') continue;
                replaceArray(goal.books);
                if (goal.choice === sourceUid)
                    goal.choice = targetUid;
            }
        }
        if (goals.earned && typeof goals.earned === 'object') {
            for (const badge of Object.values(goals.earned)) {
                if (badge && typeof badge === 'object')
                    replaceArray(badge.books);
            }
        }
    }

    async relinkReaderBook(userId, bookUid, replacementBookUid, baseRevision, targetBook = null) {
        return await this.withProgressMutation(async() => {
            const data = await this.load();
            const user = this.findProgressUser(data.users, userId);
            const sourceUid = this.normalizeBookUid(bookUid);
            const targetUid = this.normalizeBookUid(replacementBookUid);
            if (!sourceUid || !targetUid || sourceUid === targetUid)
                throw new Error('Выберите другую книгу');
            const targetMeta = this.bookMetaSnapshot(targetBook);
            const onManualShelf = (data.lists || []).some(list =>
                list.userId === user.id && !list.filters
                && this.normalizeEntries(list.books).some(entry => entry.bookUid === sourceUid)
            );
            const source = user.readerProgress[sourceUid];
            if (source) {
                if (source.relinkedTo || Number(baseRevision) !== (Number(source.revision) || 0))
                    throw new Error('Прогресс изменился. Обновите список и повторите выбор книги');
                if (user.readerProgress[targetUid] || (user.readerBookmarks[targetUid] || []).length)
                    throw new Error('У выбранной книги уже есть прогресс или закладки. Перенос отменён');
            } else if (!onManualShelf || (Number(baseRevision) || 0) !== 0) {
                throw new Error('Прогресс изменился. Обновите список и повторите выбор книги');
            }
            const updatedAt = this.nowIso();
            let progress = null;
            if (source) {
                progress = {...source, ...targetMeta, sectionId: '', pageIndex: 0, textOffset: -1,
                    hidden: false, updatedAt, revision: 1,
                    generation: Math.max(0, Number(user.readerProgressGeneration) || 0)};
                user.readerProgress[targetUid] = progress;
                user.readerBookmarks[targetUid] = (user.readerBookmarks[sourceUid] || [])
                    .map(bookmark => {
                        const copy = {...bookmark, sectionId: ''};
                        delete copy.textOffset;
                        return copy;
                    });
                // Keep the original position and notes; stale devices cannot revive this entry.
                user.readerProgress[sourceUid] = {...source, hidden: true, relinkedTo: targetUid,
                    updatedAt, revision: (Number(source.revision) || 0) + 1};
            }
            if (user.audioProgress && typeof user.audioProgress === 'object') {
                const prefix = `${sourceUid}:`;
                for (const key of Object.keys(user.audioProgress)) {
                    if (!key.startsWith(prefix)) continue;
                    const entry = user.audioProgress[key];
                    delete user.audioProgress[key];
                    const nextKey = `${targetUid}:${key.slice(prefix.length)}`;
                    if (!Object.hasOwn(user.audioProgress, nextKey))
                        user.audioProgress[nextKey] = entry;
                }
            }
            this.relinkReadingGoals(user, sourceUid, targetUid);
            for (const list of (data.lists || [])) {
                if (list.userId !== user.id || list.filters) continue;
                const listEntries = this.normalizeEntries(list.books);
                if (!listEntries.some(entry => entry.bookUid === sourceUid)) continue;
                const hasTarget = listEntries.some(entry => entry.bookUid === targetUid);
                const sourceRead = listEntries.find(entry => entry.bookUid === sourceUid)?.read === true;
                const nextEntries = [];
                for (const entry of listEntries) {
                    if (entry.bookUid === sourceUid) {
                        if (!hasTarget) {
                            nextEntries.push({
                                bookUid: targetUid,
                                read: entry.read,
                                ...(Object.keys(targetMeta).length ? targetMeta : this.extractSavedBookMeta(entry)),
                            });
                        }
                    } else if (entry.bookUid === targetUid) {
                        nextEntries.push({
                            ...entry,
                            read: entry.read || sourceRead,
                            ...this.extractSavedBookMeta(targetMeta, entry),
                        });
                    } else {
                        nextEntries.push(entry);
                    }
                }
                list.books = nextEntries;
                list.updatedAt = updatedAt;
            }
            user.updatedAt = updatedAt;
            await this.save(data);
            return {bookUid: targetUid, progress};
        });
    }

    async deleteReaderProgress(userId = '', bookUid = '', ifHidden) {
        return await this.withProgressMutation(
            async() => await this.deleteReaderProgressNow(userId, bookUid, ifHidden)
        );
    }

    async deleteReaderProgressNow(userId = '', bookUid = '', ifHidden) {
        const data = await this.load();
        const target = this.findProgressUser(data.users, userId);

        const normalizedBookUid = this.normalizeBookUid(bookUid);
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        const current = target.readerProgress?.[normalizedBookUid];
        if (ifHidden != null) {
            if (!current) return target.readerBookmarks?.[normalizedBookUid]?.length
                ? {success:false, conflict:true} : {success:true};
            if (current.hidden !== true || ifHidden?.revision !== (current.revision || 0) ||
                ifHidden?.generation !== (target.readerProgressGeneration || 0))
                return {success:false, conflict:true};
            if (target.readerBookmarks) delete target.readerBookmarks[normalizedBookUid];
        }
        if (target.readerProgress && typeof(target.readerProgress) === 'object')
            delete target.readerProgress[normalizedBookUid];

        target.updatedAt = this.nowIso();
        await this.save(data);
        return {success: true};
    }

    async clearReaderProgress(userId = '') {
        return await this.withProgressMutation(
            async() => await this.clearReaderProgressNow(userId)
        );
    }

    async clearReaderProgressNow(userId = '') {
        const data = await this.load();
        const target = this.findProgressUser(data.users, userId);

        const current = (target.readerProgress && typeof(target.readerProgress) === 'object')
            ? target.readerProgress
            : {};
        const bookUids = Object.keys(current);
        const count = bookUids.length;
        const resetAt = this.nowIso();
        const generation = Math.max(0, parseInt(target.readerProgressGeneration, 10) || 0) + 1;
        target.readerProgress = {};
        target.readerProgressGeneration = generation;
        target.readerProgressResetAt = resetAt;
        target.updatedAt = resetAt;
        await this.save(data);
        return {success: true, count, resetAt, generation, bookUids};
    }

    async addReaderBookmark(userId = '', bookUid = '', bookmark = {}) {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const normalizedBookUid = this.normalizeBookUid(bookUid);
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        if (!target.readerBookmarks || typeof(target.readerBookmarks) !== 'object')
            target.readerBookmarks = {};

        const current = Array.isArray(target.readerBookmarks[normalizedBookUid]) ? target.readerBookmarks[normalizedBookUid] : [];
        current.unshift({
            id: this.makeId(),
            sectionId: String(bookmark.sectionId || '').trim(),
            title: this.normalizeName(bookmark.title || '') || 'Закладка',
            excerpt: this.normalizeName(bookmark.excerpt || ''),
            note: this.normalizeName(bookmark.note || ''),
            percent: Number.isFinite(Number(bookmark.percent)) ? Math.max(0, Math.min(1, Number(bookmark.percent))) : 0,
            color: bookmark.color,
            textOffset: bookmark.textOffset,
            length: bookmark.length,
            createdAt: this.nowIso(),
        });

        target.readerBookmarks[normalizedBookUid] = this.normalizeReaderBookmarks({[normalizedBookUid]: current})[normalizedBookUid] || [];
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.readerBookmarks[normalizedBookUid];
    }

    async updateReaderBookmark(userId = '', bookUid = '', bookmarkId = '', patch = {}) {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const normalizedBookUid = this.normalizeBookUid(bookUid);
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        const normalizedBookmarkId = String(bookmarkId || '').trim();
        if (!normalizedBookmarkId)
            throw new Error('bookmarkId is empty');

        if (!patch || typeof(patch) !== 'object' || Array.isArray(patch))
            throw new Error('Некорректные данные закладки');

        const current = Array.isArray(target.readerBookmarks && target.readerBookmarks[normalizedBookUid])
            ? target.readerBookmarks[normalizedBookUid].map(item => ({...item}))
            : [];
        const index = current.findIndex((item) => item.id === normalizedBookmarkId);
        if (index < 0)
            throw new Error('Закладка не найдена');

        const updated = {...current[index]};
        for (const key of ['title', 'note', 'color', 'excerpt']) {
            if (utilsHasProp(patch, key))
                updated[key] = patch[key];
        }
        current[index] = updated;

        target.readerBookmarks = Object.assign({}, target.readerBookmarks, {
            [normalizedBookUid]: this.normalizeReaderBookmarks({[normalizedBookUid]: current})[normalizedBookUid] || [],
        });
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.readerBookmarks[normalizedBookUid];
    }

    async deleteReaderBookmark(userId = '', bookUid = '', bookmarkId = '') {
        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const normalizedBookUid = this.normalizeBookUid(bookUid);
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        const normalizedBookmarkId = String(bookmarkId || '').trim();
        if (!normalizedBookmarkId)
            throw new Error('bookmarkId is empty');

        const current = Array.isArray(target.readerBookmarks && target.readerBookmarks[normalizedBookUid])
            ? target.readerBookmarks[normalizedBookUid]
            : [];
        target.readerBookmarks = Object.assign({}, target.readerBookmarks, {
            [normalizedBookUid]: current.filter((item) => item.id !== normalizedBookmarkId),
        });
        target.updatedAt = this.nowIso();
        await this.save(data);
        return target.readerBookmarks[normalizedBookUid] || [];
    }

    async deleteUser(userId) {
        const data = await this.load();
        if (data.users.length <= 1)
            throw new Error('Нельзя удалить последнего пользователя');

        const index = data.users.findIndex((item) => item.id === userId);
        if (index < 0)
            throw new Error('Пользователь не найден');

        if (data.users[index].isAdmin)
            throw new Error('Нельзя удалить профиль администратора');

        const [removed] = data.users.splice(index, 1);
        data.lists = data.lists.filter((item) => item.userId !== removed.id);

        await this.save(data);
        return {
            success: true,
            nextUserId: data.users[0] ? data.users[0].id : '',
        };
    }

    countRead(entries) {
        return this.normalizeEntries(entries).filter((item) => item.read).length;
    }

    listStats(item, bookUid = '') {
        const entries = this.normalizeEntries(item.books);
        const currentEntry = (bookUid ? this.findEntry(entries, bookUid) : null);
        return {
            id: item.id,
            userId: item.userId,
            name: item.name,
            visibility: this.normalizeVisibility(item.visibility),
            createdAt: item.createdAt,
            updatedAt: item.updatedAt,
            bookCount: entries.length,
            readCount: this.countRead(entries),
            containsBook: !!currentEntry,
            readBook: !!(currentEntry && currentEntry.read),
            filters: item.filters || null,
            opds: require('./opds/ShelfOptions').normalize(item.opds),
        };
    }

    // Older shelves can carry a read flag without a corresponding reader position.
    readBookUids(user, lists) {
        const progress = user.readerProgress || {};
        const read = new Set();
        for (const [uid, row] of Object.entries(progress))
            if (Number(visibleProgress(row)?.percent) >= READ_PERCENT) read.add(uid);
        for (const list of lists)
            if (list.userId === user.id)
                for (const entry of list.books)
                    if (entry.read && !progress[entry.bookUid]) read.add(entry.bookUid);
        return read;
    }

    resolveShelfFlags(item, read) {
        for (const entry of item.books) entry.read = read.has(entry.bookUid);
        return item;
    }

    async getLists(userId = '', options = {}) {
        const {data, user} = await this.resolveUser(userId, {strict: true});
        const visibility = (options && options.visibility ? this.normalizeVisibility(options.visibility) : '');
        const read = this.readBookUids(user, data.lists);

        return data.lists
            .filter((item) => item.userId === user.id)
            .filter((item) => (!visibility || item.visibility === visibility))
            .map(item => this.resolveShelfFlags(item, read))
            .sort((a, b) => a.name.localeCompare(b.name, 'ru'));
    }

    async getOverviewShelfState(userId, preview = false) {
        const data = await this.loadSnapshot();
        const user = preview ? this.findProgressUser(data.users, userId) : this.findUser(data.users, userId, {strict:true});
        if (!user.overviewShelfIds?.length)
            return {shelfIds:[], maxShelves:maxOverviewShelves, ...(preview ? {pinned:[]} : {})};
        const lists = data.lists.filter(item => item.userId === user.id);
        const byId = new Map(lists.map(item => [item.id, item]));
        const shelfIds = overviewShelfIds(user.overviewShelfIds, byId);
        const result = {shelfIds, maxShelves:maxOverviewShelves};
        if (!preview) return result;

        const pinned = shelfIds.map(id => byId.get(id));
        const read = pinned.some(item => item.filters?.unreadOnly) ? this.readBookUids(user, lists) : new Set();
        const compact = pinned.map(item => ({id:item.id, name:item.name, filters:item.filters,
            bookUids:item.filters ? [] : item.books.slice(0, overviewShelfCandidateLimit).map(item => item.bookUid)}));
        // Capture only fields used by the preview. The old snapshot remains immutable when the store updates.
        const progressFor = uid => {
            const row = Object.hasOwn(user.readerProgress || {}, uid) ? visibleProgress(user.readerProgress[uid]) : null;
            return row ? {percent:row.percent, started:!!row.updatedAt} : null;
        };
        const overrideFor = uid => Object.hasOwn(data.metadataOverrides, uid) ? {...data.metadataOverrides[uid]} : null;
        return {...result, pinned:structuredClone(compact), read, candidateLimit:overviewShelfCandidateLimit, progressFor, overrideFor};
    }

    async setOverviewShelfIds(userId, ids) {
        if (!Array.isArray(ids) || ids.length > maxOverviewShelves)
            throw new Error(`Можно закрепить до ${maxOverviewShelves} полок в Обзоре`);
        const data = await this.load();
        const user = this.findProgressUser(data.users, userId);
        const allowed = new Set(data.lists.filter(item => item.userId === user.id).map(item => item.id));
        const shelfIds = overviewShelfIds(ids, allowed);
        if (shelfIds.length !== ids.length)
            throw new Error('Полки для Обзора должны существовать в вашем профиле и не повторяться');
        if (JSON.stringify(user.overviewShelfIds || []) !== JSON.stringify(shelfIds)) {
            user.overviewShelfIds = shelfIds;
            await this.save(data);
        }
        return {shelfIds, maxShelves:maxOverviewShelves};
    }

    async getList(userId = '', listId = '', options = {}) {
        const allowForeign = !!(options && options.allowForeign);
        const visibility = (options && options.visibility ? this.normalizeVisibility(options.visibility) : '');
        const normalizedListId = String(listId || '').trim();
        if (!normalizedListId)
            return null;

        const data = await this.load();
        let item = data.lists.find((row) => row.id === normalizedListId) || null;
        if (!item)
            return null;

        if (!allowForeign) {
            const {user} = await this.resolveUser(userId, {strict: true});
            if (item.userId !== user.id)
                return null;
        }

        if (visibility && item.visibility !== visibility)
            return null;

        const owner = data.users.find(user => user.id === item.userId);
        return owner ? this.resolveShelfFlags(item, this.readBookUids(owner, data.lists)) : item;
    }

    ensureUniqueListName(lists, userId, name, excludeId = '') {
        const duplicate = lists.find((item) => item.userId === userId && item.id !== excludeId && item.name.toLowerCase() === name.toLowerCase());
        if (duplicate)
            throw new Error('Список с таким названием уже существует');
    }

    async createList(userId = '', name, visibility = 'private', filters = null) {
        const {data, user} = await this.resolveUser(userId, {strict: true});
        const normalized = this.validateName(name);
        this.ensureUniqueListName(data.lists, user.id, normalized);

        const now = this.nowIso();
        const item = this.normalizeList({
            id: this.makeId(),
            userId: user.id,
            name: normalized,
            visibility,
            createdAt: now,
            updatedAt: now,
            books: [],
            filters,
        }, user.id);

        data.lists.push(item);
        await this.save(data);
        return item;
    }

    async renameList(userId = '', listId, name) {
        const {data, user} = await this.resolveUser(userId);
        const item = data.lists.find((row) => row.id === listId && row.userId === user.id);
        if (!item)
            throw new Error('Список не найден');

        const normalized = this.validateName(name);
        this.ensureUniqueListName(data.lists, user.id, normalized, item.id);
        item.name = normalized;
        item.updatedAt = this.nowIso();

        await this.save(data);
        return item;
    }

    async setListVisibility(userId = '', listId, visibility, opds) {
        const {data, user} = await this.resolveUser(userId);
        const item = data.lists.find((row) => row.id === listId && row.userId === user.id);
        if (!item)
            throw new Error('Список не найден');

        item.visibility = this.normalizeVisibility(visibility);
        if (opds !== undefined) item.opds = require('./opds/ShelfOptions').normalize(opds);
        item.updatedAt = this.nowIso();

        await this.save(data);
        return item;
    }

    async deleteList(userId = '', listId) {
        const {data, user} = await this.resolveUser(userId);
        const index = data.lists.findIndex((row) => row.id === listId && row.userId === user.id);
        if (index < 0)
            throw new Error('Список не найден');

        data.lists.splice(index, 1);
        if (user.overviewShelfIds) user.overviewShelfIds = user.overviewShelfIds.filter(id => id !== listId);
        await this.save(data);
        return {success: true};
    }

    findEntry(entries, bookUid) {
        return this.normalizeEntries(entries).find((item) => item.bookUid === bookUid) || null;
    }

    async setBookMembership(userId = '', listId, bookUid, enabled, book = null) {
        const {data, user} = await this.resolveUser(userId, {strict: true});
        const item = data.lists.find((row) => row.id === listId && row.userId === user.id);
        if (!item)
            throw new Error('Список не найден');
        if (item.filters) throw new Error('Состав умной полки определяется фильтрами');

        const normalizedBookUid = this.normalizeBookUid(bookUid);
        if (!normalizedBookUid)
            throw new Error('bookUid is empty');

        item.books = this.normalizeEntries(item.books);
        const existing = item.books.find((row) => row.bookUid === normalizedBookUid);

        if (enabled) {
            if (!existing)
                item.books.push({bookUid: normalizedBookUid, read: false, ...this.bookMetaSnapshot(book)});
        } else {
            item.books = item.books.filter((row) => row.bookUid !== normalizedBookUid);
        }

        this.resolveShelfFlags(item, this.readBookUids(user, data.lists));
        item.updatedAt = this.nowIso();
        await this.save(data);
        return item;
    }

    async setBookRead(userId = '', listId, bookUid, read) {
        return this.withProgressMutation(async() => {
            const context = await this.resolveUser(userId, {strict:true});
            const item = context.data.lists.find(row => row.id === listId && row.userId === context.user.id);
            if (!item) throw new Error('Список не найден');
            const uid = this.normalizeBookUid(bookUid);
            if (!uid) throw new Error('bookUid is empty');
            if (!item.filters && !this.findEntry(item.books, uid)) throw new Error('Книга не найдена в списке');
            await this.setBooksReadNow(userId, [uid], read, {}, context);
            return this.resolveShelfFlags(item, this.readBookUids(context.user, context.data.lists));
        });
    }

    async setBooksRead(userId = '', bookUids = [], read = true, options = {}) {
        return await this.withProgressMutation(
            async() => await this.setBooksReadNow(userId, bookUids, read, options)
        );
    }

    async setBooksReadNow(userId = '', bookUids = [], read = true, options = {}, context = null) {
        const {data, user} = context || await this.resolveUser(userId, {strict: true});
        const target = data.users.find((item) => item.id === user.id);
        if (!target)
            throw new Error('Пользователь не найден');

        const normalizedBookUids = Array.from(new Set((Array.isArray(bookUids) ? bookUids : [bookUids])
            .map((bookUid) => this.normalizeBookUid(bookUid))
            .filter(Boolean)));
        if (!normalizedBookUids.length)
            throw new Error('bookUids is empty');

        const bookUidSet = new Set(normalizedBookUids);
        const listIds = Array.isArray(options.listIds)
            ? new Set(options.listIds.map((id) => String(id || '').trim()).filter(Boolean))
            : null;

        if (!target.readerProgress || typeof(target.readerProgress) !== 'object')
            target.readerProgress = {};

        const updatedAt = this.nowIso();
        const generation = Math.max(0, parseInt(target.readerProgressGeneration, 10) || 0);
        let changedBooks = 0;
        for (const bookUid of normalizedBookUids) {
            const existing = target.readerProgress[bookUid];
            const completed = Number(visibleProgress(existing)?.percent) >= READ_PERCENT;
            if (completed === !!read) continue;
            changedBooks++;
            if (read) {
                const revision = (Number(existing?.revision) || 0) + 1;
                const meta = this.extractSavedBookMeta(
                    options.metaByUid?.[bookUid],
                    existing
                );
                target.readerProgress[bookUid] = {
                    percent: 1,
                    sectionId: '',
                    updatedAt,
                    hidden: false,
                    generation,
                    revision,
                    ...meta,
                };
            } else {
                delete target.readerProgress[bookUid];
            }
        }

        const updatedLists = [];
        for (const item of data.lists) {
            if (item.userId !== user.id)
                continue;
            if (listIds && !listIds.has(String(item.id || '').trim()))
                continue;

            let changed = false;
            item.books = this.normalizeEntries(item.books);
            for (const entry of item.books) {
                if (bookUidSet.has(entry.bookUid) && entry.read !== !!read) {
                    entry.read = !!read;
                    changed = true;
                }
            }

            if (changed) {
                item.updatedAt = updatedAt;
                updatedLists.push(this.listStats(item));
            }
        }

        if (changedBooks || updatedLists.length) {
            target.updatedAt = updatedAt;
            await this.save(data);
        }
        return {
            success: true,
            read: !!read,
            bookUids: normalizedBookUids,
            changedBooks,
            updatedLists,
        };
    }

    async addBooks(userId = '', listId, bookUids = []) {
        const {data, user} = await this.resolveUser(userId);
        const item = data.lists.find((row) => row.id === listId && row.userId === user.id);
        if (!item)
            throw new Error('Список не найден');
        if (item.filters) throw new Error('Состав умной полки определяется фильтрами');

        item.books = this.normalizeEntries(item.books);
        const existing = new Set(item.books.map((row) => row.bookUid));

        let added = 0;
        for (const rawUid of bookUids) {
            const bookUid = this.normalizeBookUid(rawUid);
            if (!bookUid || existing.has(bookUid))
                continue;

            existing.add(bookUid);
            item.books.push({bookUid, read: false});
            added++;
        }

        this.resolveShelfFlags(item, this.readBookUids(user, data.lists));
        item.updatedAt = this.nowIso();
        await this.save(data);
        return {item, added};
    }

    async exportData(userId = '') {
        const {data, user} = await this.resolveUser(userId);
        // Backups preserve the stored shelf flags alongside progress, including legacy conflicts.
        const lists = data.lists.filter(item => item.userId === user.id)
            .sort((a, b) => a.name.localeCompare(b.name, 'ru'));
        const listNames = new Map(lists.map(item => [item.id, item.name]));

        return {
            version: 4,
            exportedAt: this.nowIso(),
            user: {
                id: user.id,
                name: user.name,
                emailTo: user.emailTo,
                telegramChatId: user.telegramChatId,
                defaultDownloadFormat: bookFormats.normalize(user.defaultDownloadFormat),
                defaultEmailFormat: bookFormats.preference(user, 'email'),
                defaultTelegramFormat: bookFormats.preference(user, 'telegram'),
                defaultOpdsFormat: bookFormats.preference(user, 'opds'),
                emailAsZip: user.emailAsZip === true,
                telegramAsZip: user.telegramAsZip === true,
                opdsEnabled: user.opdsEnabled,
                overviewShelfLayout: overviewShelves.normalize(user.overviewShelfLayout),
                uiPreferences: uiPreferences.normalize(user.uiPreferences),
                personalRecommendationsEnabled: user.personalRecommendationsEnabled !== false,
                opdsAuthEnabled: user.opdsAuthEnabled,
                readerPreferences: await this.assets.inlinePreferences(user.id, this.normalizeReaderPreferences(user.readerPreferences)),
                readerProgress: this.normalizeReaderProgress(user.readerProgress),
                audioProgress: this.normalizeAudioProgress(user.audioProgress),
                readerBookmarks: this.normalizeReaderBookmarks(user.readerBookmarks),
                discoveryPreferences: this.normalizeDiscoveryPreferences(user.discoveryPreferences),
                libraryFollows: require('../../shared/LibraryFollows').normalize(user.libraryFollows),
                overviewShelfNames: overviewShelfIds(user.overviewShelfIds, listNames).map(id => listNames.get(id)),
            },
            lists: lists.map((item) => ({
                name: item.name,
                visibility: this.normalizeVisibility(item.visibility),
                createdAt: item.createdAt,
                updatedAt: item.updatedAt,
                books: this.normalizeEntries(item.books),
                filters: item.filters || null,
                opds: require('./opds/ShelfOptions').normalize(item.opds),
            })),
        };
    }

    async importData(userId = '', payload) {
        require('./RequestLimits').checkImport(payload, this.config);
        if (!payload || !Array.isArray(payload.lists))
            throw new Error('Некорректный файл импорта списков');

        const {data, user} = await this.resolveUser(userId);
        const target = data.users.find((item) => item.id === user.id);
        const incomingUser = (payload.user && typeof(payload.user) === 'object') ? payload.user : {};
        let importedLists = 0;
        let importedBooks = 0;
        let importedProgress = 0;
        let importedBookmarks = 0;

        if (target) {
            if (utilsHasProp(incomingUser, 'name')) {
                const normalizedName = this.validateUserName(incomingUser.name);
                const duplicateName = data.users.find((item) => item.id !== target.id && item.name.toLowerCase() === normalizedName.toLowerCase());
                if (!duplicateName)
                    target.name = normalizedName;
            }
            if (utilsHasProp(incomingUser, 'emailTo'))
                target.emailTo = String(incomingUser.emailTo || '').trim();
            if (utilsHasProp(incomingUser, 'telegramChatId'))
                target.telegramChatId = String(incomingUser.telegramChatId || '').trim();
            if (utilsHasProp(incomingUser, 'defaultDownloadFormat'))
                target.defaultDownloadFormat = bookFormats.normalize(incomingUser.defaultDownloadFormat);
            for (const field of ['defaultEmailFormat', 'defaultTelegramFormat', 'defaultOpdsFormat']) {
                if (utilsHasProp(incomingUser, field)) target[field] = bookFormats.normalize(incomingUser[field]);
            }
            for (const field of ['emailAsZip', 'telegramAsZip']) {
                if (utilsHasProp(incomingUser, field)) target[field] = incomingUser[field] === true;
            }
            if (utilsHasProp(incomingUser, 'opdsEnabled'))
                target.opdsEnabled = (incomingUser.opdsEnabled !== false);
            if (utilsHasProp(incomingUser, 'overviewShelfLayout'))
                target.overviewShelfLayout = overviewShelves.normalize(incomingUser.overviewShelfLayout);
            if (utilsHasProp(incomingUser, 'uiPreferences'))
                target.uiPreferences = uiPreferences.normalize(incomingUser.uiPreferences);
            if (utilsHasProp(incomingUser, 'personalRecommendationsEnabled'))
                target.personalRecommendationsEnabled = incomingUser.personalRecommendationsEnabled !== false;
            if (utilsHasProp(incomingUser, 'opdsAuthEnabled'))
                target.opdsAuthEnabled = (incomingUser.opdsAuthEnabled === true);
            if (!target.opdsEnabled || (utilsHasProp(incomingUser, 'opdsAuthEnabled') && !target.opdsAuthEnabled))
                delete target.opdsAppPasswordHash;
            if (utilsHasProp(incomingUser, 'readerPreferences'))
                target.readerPreferences = this.normalizeReaderPreferences(incomingUser.readerPreferences);
            if (utilsHasProp(incomingUser, 'discoveryPreferences'))
                target.discoveryPreferences = this.normalizeDiscoveryPreferences(incomingUser.discoveryPreferences);
            if (utilsHasProp(incomingUser, 'libraryFollows'))
                target.libraryFollows = require('../../shared/LibraryFollows').normalize(incomingUser.libraryFollows);

            if (utilsHasProp(incomingUser, 'audioProgress')) {
                const progress = this.normalizeAudioProgress(incomingUser.audioProgress);
                for (const [key, row] of Object.entries(progress)) row.revision = (Number(target.audioProgress?.[key]?.revision) || 0) + 1;
                target.audioProgress = {...target.audioProgress, ...progress};
            }
            if (utilsHasProp(incomingUser, 'readerProgress')) {
                const generation = Math.max(0, parseInt(target.readerProgressGeneration, 10) || 0);
                const progress = Object.fromEntries(
                    Object.entries(this.normalizeReaderProgress(incomingUser.readerProgress))
                        .map(([bookUid, row]) => [bookUid, Object.assign({}, row, {generation,
                            revision: (Number(target.readerProgress?.[bookUid]?.revision) || 0) + 1})])
                );
                target.readerProgress = Object.assign({}, target.readerProgress || {}, progress);
                importedProgress = Object.keys(progress).length;
            }

            if (utilsHasProp(incomingUser, 'readerBookmarks')) {
                const bookmarks = this.normalizeReaderBookmarks(incomingUser.readerBookmarks);
                target.readerBookmarks = Object.assign({}, target.readerBookmarks || {});
                for (const [bookUid, incomingRows] of Object.entries(bookmarks)) {
                    const current = Array.isArray(target.readerBookmarks[bookUid]) ? target.readerBookmarks[bookUid] : [];
                    const seenIds = new Set(current.map((item) => String(item.id || '').trim()).filter(Boolean));
                    const merged = current.slice();
                    for (const bookmark of incomingRows) {
                        if (seenIds.has(bookmark.id))
                            continue;

                        seenIds.add(bookmark.id);
                        merged.push(bookmark);
                        importedBookmarks++;
                    }
                    target.readerBookmarks[bookUid] = this.normalizeReaderBookmarks({[bookUid]: merged})[bookUid] || [];
                }
            }

            target.updatedAt = this.nowIso();
        }

        for (const incoming of payload.lists) {
            const normalizedIncoming = this.normalizeList({
                name: incoming.name,
                visibility: incoming.visibility,
                books: incoming.books,
                filters: incoming.filters,
                opds: incoming.opds,
                createdAt: incoming.createdAt,
                updatedAt: incoming.updatedAt,
                userId: user.id,
            }, user.id);

            let item = data.lists.find((row) => row.userId === user.id && row.name.toLowerCase() === normalizedIncoming.name.toLowerCase());

            if (!item) {
                item = {
                    id: this.makeId(),
                    userId: user.id,
                    name: normalizedIncoming.name,
                    visibility: normalizedIncoming.visibility,
                    createdAt: normalizedIncoming.createdAt,
                    updatedAt: normalizedIncoming.updatedAt,
                    books: [],
                };
                data.lists.push(item);
                importedLists++;
            }

            item.visibility = this.normalizeVisibility(item.visibility || normalizedIncoming.visibility);
            item.books = this.normalizeEntries(item.books);
            const existing = new Map(item.books.map((row) => [row.bookUid, row]));

            for (const entry of normalizedIncoming.books) {
                if (!existing.has(entry.bookUid)) {
                    existing.set(entry.bookUid, {bookUid: entry.bookUid, read: !!entry.read});
                    importedBooks++;
                } else if (entry.read) {
                    existing.get(entry.bookUid).read = true;
                }
            }

            item.books = Array.from(existing.values());
            item.filters = normalizedIncoming.filters;
            if (utilsHasProp(incoming, 'opds')) item.opds = normalizedIncoming.opds;
            item.updatedAt = this.nowIso();
        }

        if (target && Array.isArray(incomingUser.overviewShelfNames)) {
            const names = new Map(data.lists.filter(item => item.userId === user.id).map(item => [item.name.toLowerCase(), item.id]));
            const importedNames = new Set(payload.lists.map(item => this.validateName(item.name).toLowerCase()));
            const incomingIds = incomingUser.overviewShelfNames.slice(0, maxOverviewShelves)
                .map(name => typeof name === 'string' && name.trim().toLowerCase())
                .filter(name => importedNames.has(name)).map(name => names.get(name));
            target.overviewShelfIds = overviewShelfIds([...incomingIds, ...(target.overviewShelfIds || [])], new Set(names.values()));
        }
        await this.save(data);
        return {importedLists, importedBooks, importedProgress, importedBookmarks};
    }
}

function utilsHasProp(obj, prop) {
    return !!obj && Object.prototype.hasOwnProperty.call(obj, prop);
}

// Every asynchronous store operation may read or change the persisted state (even
// load can bootstrap it). Keep its entire call tree in one reentrant transaction.
for (const name of Object.getOwnPropertyNames(ReadingListStore.prototype)) {
    const method = ReadingListStore.prototype[name];
    if (method.constructor.name === 'AsyncFunction') {
        ReadingListStore.prototype[name] = function(...args) {
            return withFileTransaction(this.file, () => method.apply(this, args));
        };
    }
}

module.exports = ReadingListStore;
