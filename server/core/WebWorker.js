const os = require('os');
const path = require('path');
const crypto = require('crypto');
const fs = require('fs-extra');
const _ = require('lodash');
const iconv = require('iconv-lite');
const axios = require('axios');
const FormData = require('form-data');
const telegramNetwork = require('../../shared/TelegramNetwork');
const telegramTransport = require('./TelegramTransport');
const nodemailer = require('nodemailer');

const ZipReader = require('./ZipReader');
const RustBookArchive = require('./RustBookArchive');
const directoryDiagnostics = require('./DirectoryDiagnostics');
const bookFileCache = require('./BookFileCache');
const LockQueue = require('./LockQueue');
const WorkerState = require('./WorkerState');//singleton
const DbSearcher = require('./DbSearcher');
const InpxHashCreator = require('./InpxHashCreator');
const RemoteLib = require('./RemoteLib');//singleton
const FileDownloader = require('./FileDownloader');
const ReadingListStore = require('./ReadingListStore');
const readerProgressJournal = require('./ReaderProgressJournal');
const {withFileTransaction, writeFileAtomic} = require('./FilePersistence');
const profilePassword = require('./ProfilePassword');
const profileTotp = require('./ProfileTotp');
const profileAuthPolicy = require('./ProfileAuthPolicy');
const profileGenreFilter = require('../../shared/ProfileGenreFilter');
const trustedDevices = require('./ProfileTrustedDevices');
const SecretStore = require('./SecretStore');
const ProfileSessions = require('./ProfileSessions');
const {ProfileTotpAttempts} = require('./ProfileTotpAttempts');
const ProfileTotpEnrollments = require('./ProfileTotpEnrollments');
const imageUtils = require('./ImageUtils');
const imageRuntime = require('./ImageRuntime');
const epubRestorer = require('./EpubRestorer');
const externalTools = require('./ExternalTools');
const libraryReviews = require('./LibraryReviews');
const reviewRuntime = require('./ReviewRuntime');
const bookAssets = require('./BookAssets');
const bookConverter = require('./BookConverter');
const bookNaming = require('./BookNaming');
const bookFormats = require('../../shared/BookFormats');
const previewMetadata = require('../../shared/BookPreview');
const runtimeMetrics = require('./RuntimeMetrics');
const resourceRuntime = require('./ResourceRuntime');
const {isResourceError} = require('./ResourcePolicy');

const asyncExit = new (require('./AsyncExit'))();
const appLogger = new (require('./AppLogger'))();//singleton
const log = appLogger.log;
const utils = require('./utils');
const genreTree = require('./genres');
const Fb2Helper = require('./fb2/Fb2Helper');
const Fb2Parser = require('./fb2/Fb2Parser');
const ConfigManager = require('../config');
const {getEnabledLibrarySources} = require('./LibrarySources');
const {relativeName, relativeToRoot, realPathWithin} = require('./LibraryPaths');

//server states
const ssNormal = 'normal';
const ssDbLoading = 'db_loading';
const ssDbCreating = 'db_creating';
const profileSessionTokenBytes = 24;

function invalidProfileCredentials() {
    return Object.assign(new Error('Неверный логин, пароль или код'), {code:'INPX_INVALID_PROFILE_CREDENTIALS'});
}

function needProfileOtp() {
    return Object.assign(new Error('Введите код двухфакторной защиты'), {code:'need_profile_otp'});
}

function needProfileOtpSetup() {
    return Object.assign(new Error('Настройте обязательный OTP в веб-интерфейсе INPX Web'), {code:'need_profile_otp_setup'});
}

const stateToText = {
    [ssNormal]: '',
    [ssDbLoading]: 'Загрузка поисковой базы',
    [ssDbCreating]: 'Создание поисковой базы',
};

const checkReleaseInterval = 7*60*60*1000;//каждые 7 часов
const discoveryCacheTtl = 15*60*1000;//15 minutes
const discoveryCacheBytes = 8 * 1024 ** 2;
const discoveryNewestWindows = [7, 30, 90, 180, 365];
const discoveryStaleGrace = 24 * 60 * 60 * 1000;
const externalDiscoveryCacheVersion = 'v4';
const bookAssetVersion = 'fblibrary-assets-v5';
const fb2AssetVersion = 'fb2-images-v7';
const bookInfoVersion = 'fb2-images-v9';
const bookCardVersion = 'card-v1';
const bookGalleryLimit = 18;

function assetVersionFor(ext) {
    return String(ext || '').toLowerCase() === 'fb2' ? fb2AssetVersion : bookAssetVersion;
}

function cleanDirInterval(config) {
    const minutes = parseFloat(config.cacheCleanInterval);
    if (!Number.isFinite(minutes) || minutes <= 0)
        return 0;

    return minutes*60*1000;
}

function cleanDirNextAlignedDelay(config, now = new Date()) {
    const interval = cleanDirInterval(config);
    if (!interval)
        return null;

    const date = now instanceof Date ? now : new Date(now);
    const localTime = date.getTime() - date.getTimezoneOffset()*60*1000;
    const remainder = ((localTime % interval) + interval) % interval;
    return Math.round(remainder === 0 ? 0 : interval - remainder);
}

function parseCronField(field, min, max, options = {}) {
    const text = String(field || '').trim().toLowerCase();
    const values = new Set();
    const aliases = options.aliases || {};
    const normalize = options.normalize || (value => value);
    const inputMin = options.inputMin === undefined ? min : options.inputMin;
    const inputMax = options.inputMax === undefined ? max : options.inputMax;
    const parseValue = (value) => {
        const normalized = aliases[String(value || '').toLowerCase()];
        const number = parseInt(normalized !== undefined ? normalized : value, 10);
        if (!Number.isFinite(number))
            throw new Error(`Некорректное значение cron: ${value}`);

        if (number < inputMin || number > inputMax)
            throw new Error(`Значение cron вне диапазона: ${value}`);

        return number;
    };

    if (!text)
        throw new Error('Пустое поле cron');

    for (const token of text.split(',')) {
        const item = token.trim();
        if (!item)
            throw new Error('Пустое значение cron');

        const [rangeText, stepText] = item.split('/');
        const step = stepText === undefined ? 1 : parseInt(stepText, 10);
        if (!Number.isFinite(step) || step <= 0)
            throw new Error(`Некорректный шаг cron: ${item}`);

        let start;
        let end;
        if (rangeText === '*') {
            start = min;
            end = max;
        } else if (rangeText.includes('-')) {
            const parts = rangeText.split('-');
            if (parts.length !== 2)
                throw new Error(`Некорректный диапазон cron: ${item}`);

            start = parseValue(parts[0]);
            end = parseValue(parts[1]);
        } else {
            start = parseValue(rangeText);
            end = start;
        }

        if (start > end)
            throw new Error(`Некорректный диапазон cron: ${item}`);

        for (let value = start; value <= end; value += step) {
            const normalized = normalize(value);
            if (normalized < min || normalized > max)
                throw new Error(`Значение cron вне диапазона: ${value}`);

            values.add(normalized);
        }
    }

    return values;
}

function parseCleanDirCron(schedule) {
    const fields = String(schedule || '').trim().split(/\s+/);
    if (fields.length !== 5)
        throw new Error('Расписание кэша должно быть в формате cron из 5 полей: минута час день месяц день-недели');

    const monthAliases = {
        jan: 1, feb: 2, mar: 3, apr: 4, may: 5, jun: 6,
        jul: 7, aug: 8, sep: 9, oct: 10, nov: 11, dec: 12,
    };
    const weekAliases = {
        sun: 0, mon: 1, tue: 2, wed: 3, thu: 4, fri: 5, sat: 6,
    };

    return {
        minute: parseCronField(fields[0], 0, 59),
        hour: parseCronField(fields[1], 0, 23),
        dayOfMonth: parseCronField(fields[2], 1, 31),
        month: parseCronField(fields[3], 1, 12, {aliases: monthAliases}),
        dayOfWeek: parseCronField(fields[4], 0, 6, {
            aliases: weekAliases,
            inputMax: 7,
            normalize: value => value === 7 ? 0 : value,
        }),
        dayOfMonthAny: fields[2] === '*',
        dayOfWeekAny: fields[4] === '*',
    };
}

function cleanDirCronMatches(parsed, date) {
    if (!parsed.minute.has(date.getMinutes()) || !parsed.hour.has(date.getHours()) || !parsed.month.has(date.getMonth() + 1))
        return false;

    const dayOfMonthMatches = parsed.dayOfMonth.has(date.getDate());
    const dayOfWeekMatches = parsed.dayOfWeek.has(date.getDay());
    if (parsed.dayOfMonthAny && parsed.dayOfWeekAny)
        return true;
    if (parsed.dayOfMonthAny)
        return dayOfWeekMatches;
    if (parsed.dayOfWeekAny)
        return dayOfMonthMatches;

    return dayOfMonthMatches || dayOfWeekMatches;
}

function cleanDirNextCronDelay(schedule, now = new Date()) {
    const parsed = parseCleanDirCron(schedule);
    const current = now instanceof Date ? now : new Date(now);
    const candidate = new Date(current.getTime());
    candidate.setSeconds(0, 0);

    if (cleanDirCronMatches(parsed, candidate))
        return 0;

    candidate.setMinutes(candidate.getMinutes() + 1);
    for (let i = 0; i < 366*24*60; i++) {
        if (cleanDirCronMatches(parsed, candidate))
            return Math.max(0, candidate.getTime() - current.getTime());

        candidate.setMinutes(candidate.getMinutes() + 1);
    }

    throw new Error('Не удалось найти следующий запуск cron в пределах года');
}

function cleanDirSchedule(config) {
    if (!utils.hasProp(config, 'cacheCleanSchedule'))
        return null;

    return String(config.cacheCleanSchedule || '').trim();
}

function cleanDirNextScheduledDelay(config, now = new Date()) {
    const schedule = cleanDirSchedule(config);
    if (schedule !== null)
        return schedule ? cleanDirNextCronDelay(schedule, now) : null;

    return cleanDirNextAlignedDelay(config, now);
}

function cleanDirMaxSize(value) {
    if (value === null || value === undefined || value === '')
        return null;

    const maxSize = Number(value);
    return (Number.isFinite(maxSize) && maxSize >= 0 ? maxSize : null);
}

const {READ_PERCENT, progressPercent, visibleProgress} = require('../../shared/ReadingProgress');

function isReadingInProgress(progress) {
    return !!visibleProgress(progress) && !((Number(progress.percent) || 0) >= READ_PERCENT);
}

function cleanDirTargetRatio(value) {
    const ratio = Number(value);
    if (!Number.isFinite(ratio) || ratio <= 0)
        return 0.8;

    return Math.max(0.1, Math.min(1, ratio));
}

function cleanDirTargetSize(maxSize, value, ratio) {
    const targetSize = cleanDirMaxSize(value);
    if (targetSize !== null)
        return Math.max(0, Math.min(maxSize, targetSize));

    return Math.floor(maxSize * cleanDirTargetRatio(ratio));
}

function normalizeVersionTag(value = '') {
    return String(value || '').trim().replace(/^v/i, '');
}

function parseReleaseVersion(value = '') {
    const normalized = normalizeVersionTag(value);
    const [mainPart, prePart = ''] = normalized.split('-', 2);
    const main = mainPart.split('.').map(part => parseInt(part || '0', 10) || 0);
    while (main.length < 3)
        main.push(0);

    let pre = null;
    if (prePart) {
        const match = prePart.match(/^([a-z]+)(?:[.\-]?(\d+))?$/i);
        if (match) {
            pre = {
                label: String(match[1] || '').toLowerCase(),
                num: parseInt(match[2] || '0', 10) || 0,
            };
        } else {
            pre = {
                label: prePart.toLowerCase(),
                num: 0,
            };
        }
    }

    return {main, pre};
}

function compareReleaseVersions(left = '', right = '') {
    const a = parseReleaseVersion(left);
    const b = parseReleaseVersion(right);

    for (let i = 0; i < 3; i++) {
        if (a.main[i] !== b.main[i])
            return (a.main[i] > b.main[i] ? 1 : -1);
    }

    if (!a.pre && !b.pre)
        return 0;
    if (!a.pre)
        return 1;
    if (!b.pre)
        return -1;

    if (a.pre.label !== b.pre.label)
        return a.pre.label.localeCompare(b.pre.label);

    if (a.pre.num !== b.pre.num)
        return (a.pre.num > b.pre.num ? 1 : -1);

    return 0;
}

function getUserDisplayName(user = {}) {
    const name = String(user.name || '').trim();
    if (isAnonymousDefaultUser(user))
        return 'Без профиля';
    return name;
}

function isAnonymousDefaultUser(user = {}) {
    const name = String(user.name || '').trim();
    return user.id === 'default' && (name === 'Основной' || name === 'Без профиля') && !user.login && !user.passwordHash;
}

function isRcReleaseTag(value = '') {
    return /-rc(?:[.\-]?\d+)?$/i.test(normalizeVersionTag(value));
}

function resolveReleaseChannel(config = {}) {
    const raw = String(config.updateChannel || '').trim().toLowerCase();
    if (raw === 'rc' || raw === 'stable')
        return raw;

    return (isRcReleaseTag(config.version) ? 'rc' : 'stable');
}

function decodeExternalText(value = '') {
    return _.unescape(String(value || ''))
        .replace(/\u00a0/g, ' ')
        .replace(/\s+/g, ' ')
        .trim();
}

function stripExternalHtml(value = '') {
    return decodeExternalText(String(value || '')
        .replace(/<script[\s\S]*?<\/script>/gi, ' ')
        .replace(/<style[\s\S]*?<\/style>/gi, ' ')
        .replace(/<[^>]+>/g, ' '));
}

function toAbsoluteExternalUrl(baseUrl = '', value = '') {
    const raw = String(value || '').trim();
    if (!raw)
        return '';

    try {
        return new URL(raw, baseUrl).toString();
    } catch (e) {
        return raw;
    }
}

function getExternalItemKind(sourceUrl = '', itemUrl = '') {
    const absoluteUrl = String(itemUrl || '').trim();
    if (!absoluteUrl)
        return '';

    try {
        const source = new URL(String(sourceUrl || '').trim() || absoluteUrl);
        const target = new URL(absoluteUrl, source);
        const hostname = String(target.hostname || '').toLowerCase();
        const pathname = String(target.pathname || '').toLowerCase();

        if (hostname.endsWith('litres.ru')) {
            if (/\/book\//.test(pathname))
                return 'book';
            if (/\/genre\//.test(pathname))
                return 'genre';
            return '';
        }

        return 'book';
    } catch (e) {
        return 'book';
    }
}

function parseExternalHttpUrl(value, base) {
    const url = new URL(value, base);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password)
        throw new Error('Недопустимый URL внешней витрины');
    return url;
}

function sanitizeExternalBrowseUrl(baseUrl = '', browseUrl = '') {
    const rawBaseUrl = String(baseUrl || '').trim();
    const rawBrowseUrl = String(browseUrl || '').trim();
    if (!rawBaseUrl || !rawBrowseUrl)
        return '';

    try {
        const base = parseExternalHttpUrl(rawBaseUrl);
        const target = parseExternalHttpUrl(rawBrowseUrl, base);
        if (base.origin !== target.origin)
            return '';

        target.hash = '';
        return target.toString();
    } catch (e) {
        return '';
    }
}

function buildExternalFlagsByUrl(sourceUrl = '') {
    const normalized = String(sourceUrl || '').trim().toLowerCase();
    return {
        isNew: /\/showroom\/new\/|\/catalog\/new\/|\/novinki\/|\/new\/|[?&]new\b/.test(normalized),
        isBestseller: /\/popular\/|\/bestsellers?\/|best[_-]?seller|хиты|popular/.test(normalized),
    };
}

function buildExternalFeedIdentity(item = {}) {
    const title = normalizeDiscoveryText(item.title || '');
    if (!title)
        return '';

    const kind = String(item.kind || 'book').trim().toLowerCase() || 'book';
    const author = normalizeAuthorText(item.author || '');
    if (author)
        return `${kind}|${title}|${author}`;

    const url = String(item.url || '').trim().toLowerCase();
    return `${kind}|${title}|${url}`;
}

function dedupeExternalFeedItems(items = [], limit = 8) {
    const result = [];
    const seen = new Set();

    for (const item of items) {
        const title = decodeExternalText(item.title || '');
        const url = String(item.url || '').trim();
        if (!title || !url)
            continue;

        const key = buildExternalFeedIdentity(Object.assign({}, item, {title}))
            || `${title.toLowerCase()}|${url.toLowerCase()}`;
        if (seen.has(key))
            continue;
        seen.add(key);
        result.push(Object.assign({}, item, {title}));
        if (result.length >= limit)
            break;
    }

    return result;
}

function buildExternalGenreOptions(items = [], sourceUrl = '') {
    const result = [];
    const seen = new Set();

    for (const item of (Array.isArray(items) ? items : [])) {
        if (String(item && item.kind || '').trim().toLowerCase() !== 'genre')
            continue;

        const label = decodeExternalText(item.title || item.name || '');
        const url = sanitizeExternalBrowseUrl(sourceUrl, item.url || item.link || '');
        if (!label || !url || seen.has(url))
            continue;

        seen.add(url);
        result.push({
            label,
            value: url,
        });
    }

    return result;
}

function limitExternalFeedItemsByBooks(items = [], bookLimit = 8) {
    const result = [];
    const maxBooks = Math.max(1, parseInt(bookLimit, 10) || 8);
    let bookCount = 0;
    let hasMore = false;

    for (const item of (Array.isArray(items) ? items : [])) {
        const kind = String(item && item.kind || 'book').trim().toLowerCase() || 'book';
        if (kind !== 'genre') {
            if (bookCount >= maxBooks) {
                hasMore = true;
                break;
            }
            bookCount++;
        }

        result.push(item);
    }

    return {items: result, hasMore};
}

function buildReleaseCheckRequest(checkReleaseLink = '', channel = 'stable') {
    const baseLink = String(checkReleaseLink || '').trim();
    if (!baseLink)
        return null;

    if (channel === 'rc') {
        const rcLink = baseLink.replace(/\/latest\/?$/i, '');
        const separator = (rcLink.includes('?') ? '&' : '?');
        return {url: `${rcLink}${separator}per_page=20`};
    }

    return {url: baseLink};
}

function pickReleaseFromPayload(payload, channel = 'stable') {
    const list = (Array.isArray(payload) ? payload : [payload])
        .filter(item => item && item.tag_name && !item.draft);

    if (channel === 'rc') {
        return list
            .filter(item => item.prerelease || isRcReleaseTag(item.tag_name))
            .sort((a, b) => compareReleaseVersions(b.tag_name, a.tag_name))[0] || null;
    }

    return list
        .filter(item => !item.prerelease)
        .sort((a, b) => compareReleaseVersions(b.tag_name, a.tag_name))[0] || null;
}

function decodeHtmlBuffer(data) {
    let text = iconv.decode(data, 'utf8');
    if (text.includes('\uFFFD'))
        text = iconv.decode(data, 'win1251');

        return text;
}

function decodeArchiveText(data) {
    let text = iconv.decode(data, 'utf8');
    if (text.includes('\uFFFD'))
        text = iconv.decode(data, 'win1251');

    return text;
}

function stripHtml(html) {
    return (html || '')
        .replace(/<br\s*\/?>/gi, '\n')
        .replace(/<\/p>/gi, '\n')
        .replace(/<[^>]+>/g, ' ')
        .replace(/&nbsp;/gi, ' ')
        .replace(/&amp;/gi, '&')
        .replace(/&quot;/gi, '"')
        .replace(/&#39;/gi, '\'')
        .replace(/&lt;/gi, '<')
        .replace(/&gt;/gi, '>')
        .replace(/\s+/g, ' ')
        .trim();
}

function normalizeAuthorText(value) {
    return stripHtml(value)
        .toLowerCase()
        .replace(/ё/g, 'е')
        .replace(/[()[\]{}.,;:!?'"`«»]/g, ' ')
        .replace(/\s+/g, ' ')
        .trim();
}

function formatTemplate(template, book = {}) {
    return String(template || '')
        .replace(/\$\{AUTHOR\}/g, book.author || '')
        .replace(/\$\{TITLE\}/g, book.title || '')
        .replace(/\$\{SERIES\}/g, book.series || '')
        .replace(/\$\{EXT\}/g, book.ext || '');
}

function buildAuthorVariants(author) {
    const result = new Set();
    const normalized = normalizeAuthorText(author);
    if (normalized)
        result.add(normalized);

    const parts = (author || '')
        .split(',')
        .map(part => normalizeAuthorText(part))
        .filter(Boolean);

    if (parts.length) {
        result.add(parts.join(' '));
        result.add(parts.join(', '));
    }

    if (parts.length > 1)
        result.add([...parts].reverse().join(' '));

    return Array.from(result)
        .filter(value => value.length >= 3)
        .sort((a, b) => b.length - a.length);
}

function normalizeDiscoveryText(value) {
    return stripHtml(value)
        .toLowerCase()
        .replace(/ё/g, 'е')
        .replace(/&[a-z0-9#]+;/gi, ' ')
        .replace(/[^a-zа-я0-9]+/gi, ' ')
        .replace(/\s+/g, ' ')
        .trim();
}

function isSensitiveDiscoveryGenre(value = '') {
    const normalized = String(value || '').trim().toLowerCase();
    return /(?:erotic|erotica|sex|adult|porn|hentai|bdsm|18\+|эрот|секс|порн|интим)/i.test(normalized);
}

function extractDiscoveryAuthorTokens(author = '') {
    return Array.from(new Set(
        normalizeDiscoveryText(author)
            .split(' ')
            .map(token => token.trim())
            .filter(token => token.length >= 3)
    ));
}

function getPrimaryDiscoveryAuthor(persons = []) {
    const list = (Array.isArray(persons) ? persons : [])
        .filter(person => person && String(person.role || '').toLowerCase() === 'author')
        .map(person => String(person.full_name || '').trim())
        .filter(Boolean);

    return (list.length ? list[0] : '');
}

function flibraryAuthorHash(author) {
    return crypto.createHash('md5')
        .update((author || '').split(/\s+/).filter(Boolean).join(' ').toLowerCase().trim(), 'utf8')
        .digest('hex');
}

function getAuthorArchiveEntryHash(entryName = '') {
    const normalized = String(entryName || '').replace(/\\/g, '/');
    const baseName = path.basename(normalized, path.extname(normalized)).toLowerCase();
    return /^[a-f0-9]{32}$/.test(baseName) ? baseName : '';
}

//singleton
let instance = null;

function opdsFlags(patch) {
    const flags = {};
    for (const key of ['listAnnotations', 'pageEntries']) {
        if (!utils.hasProp(patch, key)) continue;
        if (typeof patch[key] !== 'boolean') throw new Error('opds.' + key + ': true или false');
        flags[key] = patch[key];
    }
    return flags;
}

class WebWorker {
    constructor(config, readingListStore, options = {}) {
        if (!instance) {
            this.config = config;
            this.workerState = new WorkerState();

            this.remoteLib = null;
            if (config.remoteLib) {
                this.remoteLib = new RemoteLib(config);
            }
            
            this.inpxHashCreator = new InpxHashCreator(config);
            this.readingListStore = readingListStore || new ReadingListStore(config);
            this.fb2Helper = new Fb2Helper();
            this.inpxFileHash = '';
            this.discoveryCache = new Map();
            this.sharedDiscoveryConfig = null;
            this.resetLibraryAssetCaches();
            this.cacheCleanTimer = null;
            this.cacheCleanRunning = false;

            this.wState = this.workerState.getControl('server_state');
            this.myState = '';
            this.db = null;
            this.dbSearcher = null;
            this.adminEvents = [];
            const cpuUsage = process.cpuUsage();
            this.adminCpuSnapshot = {
                at: Date.now(),
                totalMicros: cpuUsage.user + cpuUsage.system,
            };
            appLogger.setEventListener((level, message) => {
                const eventLevel = (level >= LM_ERR ? 'error' : 'warn');
                this.addAdminEvent(eventLevel, 'system', message);
            });

            asyncExit.add(async() => {
                this.indexBootController?.abort();
                this.indexRefreshController?.abort();
                await this.indexBoot;
                await this.indexRefresh;
                await this.closeDb();
            });

            this.indexBootController = null;
            this.indexBoot = null;
            this.indexBootStarted = false;
            this.getBackupVault();
            asyncExit.add(() => this.backupVault?.stop());
            if (options.deferIndexBoot)
                this.setMyState(ssDbLoading);
            else
                this.startIndexBoot();
            this.periodicLogServerStats();//no await

            this.periodicCleanDir();//no await
            this.periodicCheckInpx();//no await
            this.periodicCheckNewRelease();//no await
            this.getTelegramBot().configure();
            asyncExit.add(async() => {this.telegramBot.stop(); await this.telegramBot.idle();});

            instance = this;
        }

        return instance;
    }

    startIndexBoot() {
        this.getBackupVault().start();
        if (this.indexBoot || this.indexBootStarted || this.indexRefresh)
            return this.indexBoot || this.indexRefresh;
        this.indexBootStarted = true;
        this.indexBootController = new AbortController();
        this.indexBoot = this.loadOrCreateDb(false, 0, this.indexBootController.signal).finally(() => {
            this.indexBootController = null;
            this.indexBoot = null;
        });
        return this.indexBoot;
    }

    checkMyState() {
        if (this.myState != ssNormal)
            throw new Error('server_busy');
    }

    async getIndexStatus() {
        const workerState = this.wState.get() || {};
        const databaseAvailable = !!this.db && this.db.available !== false;
        const ready = this.myState === ssNormal && databaseAvailable && !!this.dbSearcher;
        const result = {
            ready,
            updating: workerState.updating === true,
            state: this.myState || workerState.state || '',
            serverMessage: workerState.serverMessage || '',
            job: workerState.job || '',
            jobMessage: workerState.jobMessage || '',
            jobStep: workerState.jobStep || 0,
            jobStepCount: workerState.jobStepCount || 0,
            progress: workerState.progress || 0,
            recsLoaded: workerState.recsLoaded || 0,
            inpxFileHash: this.inpxFileHash || '',
            dbLoaded: databaseAvailable,
            searchReady: databaseAvailable && !!this.dbSearcher,
            version: this.config.version,
            sources: (Array.isArray(this.config.librarySources) ? this.config.librarySources : []).map(source => ({
                id: source.id,
                name: source.name,
                enabled: source.enabled !== false,
            })),
        };

        if (this.db?.available === false) {
            result.state = 'database_unavailable';
            result.error = 'Каталог недоступен после остановки обработчика базы данных. Перезапустите сервер.';
            result.serverMessage = result.error;
        }

        if (ready) {
            try {
                const dbConfig = await this.dbConfig();
                result.inpxHash = dbConfig.inpxHash || '';
                result.stats = dbConfig.stats || {};
                result.inpxInfo = dbConfig.inpxInfo || {};
                result.indexUpdate = dbConfig.indexUpdate || null;
            } catch (e) {
                result.ready = false;
                result.error = e.message;
            }
        }

        return result;
    }

    setMyState(newState, workerState = {}) {
        const clearJob = newState !== this.myState ? {job: '', jobMessage: '', jobStep: 0, progress: 0} : {};
        this.myState = newState;
        this.wState.set(Object.assign(clearJob, workerState, {
            state: newState,
            serverMessage: stateToText[newState]
        }));
    }

    async closeDb() {
        try {
            await this.ebookReader?.close?.(); this.ebookReader = null;
            await this.bookPreview?.close?.(); this.bookPreview = null;
            await this.libraryIsbnIndex?.close?.(); this.libraryIsbnIndex = null;
            if (this.catalogDiscovery) {await this.catalogDiscovery.close(); this.catalogDiscovery = null;}
            if (this.dbSearcher) {await this.dbSearcher.close(); this.dbSearcher = null;}
        } finally {
            this.authorInfoCache?.close?.();
            this.discoveryCache?.close?.();
            this.discoveryCache = null;
            clearTimeout(this.authorArchiveLease?.timer);
            for (const state of this.reviewArchiveStates?.values() || []) clearTimeout(state.idleTimer);
            this.reviewArchiveStates?.clear();
            const db = this.db;
            this.db = null;
            await db?.unlock();
        }
    }

    async createDb(dbPath, previousPath = '', signal) {
        this.setMyState(ssDbCreating);
        log('Searcher DB create start');

        const oldDbPath = path.join(this.config.dataDir, 'db');
        const identityDbPath = path.resolve(oldDbPath) !== path.resolve(dbPath)
            && await fs.pathExists(path.join(oldDbPath, 'book')) ? oldDbPath : '';
        await require('./IndexBuilder').buildIndexInWorker({...this.indexBuildConfig(), identityDbPath}, dbPath, previousPath, state => {
            this.setMyState(ssDbCreating, state);
            if (state.fileName)
                log(`  load ${state.fileName}`);
            if (state.recsLoaded)
                log(`  processed ${state.recsLoaded} records`);
            if (state.job)
                log(`  ${state.job}`);
        }, signal);

        log('Searcher DB successfully created');
    }

    async loadOrCreateDb(recreate = false, iteration = 0, refreshSignal) {
        this.setMyState(ssDbLoading);

        try {
            refreshSignal?.throwIfAborted();
            const config = this.config;
            const dbPath = `${config.dataDir}/db`;
            if (!await fs.pathExists(dbPath) && await fs.pathExists(`${dbPath}.previous`))
                await fs.move(`${dbPath}.previous`, dbPath);

            this.inpxFileHash = await this.inpxHashCreator.getInpxFileHash();

            const hasDb = await fs.pathExists(dbPath);
            if (!hasDb) recreate = true;

            //удалим БД если нужно
            if (config.recreateDb || recreate) {
                if (hasDb && iteration === 0) {
                    // A second server sharing the data directory must not move
                    // another process's active catalogue during --recreate.
                    const release = await require('./CatalogueLock').lock(dbPath);
                    await release();
                }
                const staging = `${dbPath}.building-${utils.randomHexString(8)}`;
                const previous = `${dbPath}.previous`;
                try {
                    await this.createDb(staging, config.recreateDb || iteration > 0 || !hasDb ? '' : dbPath, refreshSignal);
                    refreshSignal?.throwIfAborted();
                    await fs.remove(previous);
                    if (await fs.pathExists(dbPath)) await fs.move(dbPath, previous);
                    try { await fs.move(staging, dbPath); }
                    catch (error) { if (await fs.pathExists(previous)) await fs.move(previous, dbPath); throw error; }
                    await fs.remove(previous);
                } catch (error) {
                    await fs.remove(staging);
                    if (refreshSignal?.aborted) return;
                    if (!await fs.pathExists(dbPath)) throw error;
                    log(LM_ERR, `Index update failed; keeping previous index: ${error.message}`);
                }
            }

            refreshSignal?.throwIfAborted();
            this.setMyState(ssDbLoading);
            log('Searcher DB loading');
            let catalogue;
            try {
                catalogue = await this.openCatalogue(dbPath);
            } catch (e) {
                log(LM_ERR, `Database error: ${e.message}`);
                if (iteration < 1 && !/^Database locked:/.test(e.message)
                    && e.causeCode !== 'ERR_WORKER_OUT_OF_MEMORY') {
                    log('Recreating DB');
                    return await this.loadOrCreateDb(true, iteration + 1, refreshSignal);
                }
                throw e;
            }

            if (hasDb && !recreate && !config.recreateDb) {
                const indexVersion = catalogue.searcher.dbConfig.dbVersion;
                // Schema 15 introduced the source table and preceded the version marker.
                const compatible = String(indexVersion) === String(config.dbVersion)
                    || (indexVersion == null && String(config.dbVersion) === '15'
                        && await catalogue.db.tableExists({table:'source'}));
                if (!compatible) {
                    try {await catalogue.searcher.close();}
                    finally {await catalogue.db.unlock();}
                    return await this.loadOrCreateDb(true, iteration + 1, refreshSignal);
                }
            }

            if (refreshSignal?.aborted) {
                try {await catalogue.searcher.close();}
                finally {await catalogue.db.unlock();}
                return;
            }
            this.useCatalogue(catalogue);
            if (hasDb && !(config.recreateDb || recreate)) {
                const check = this.checkIndexOnStart();
                this.indexStartupCheck = check;
                check.finally(() => {if (this.indexStartupCheck === check) this.indexStartupCheck = null;});
            } else {
                this.indexStartupCheck = null;
            }
        } catch (e) {
            if (refreshSignal?.aborted) return;
            log(LM_FATAL, e.message);
            asyncExit.exit(1);
        }
    }

    async checkIndexOnStart() {
        const db = this.db;
        try {
            if (await this.inpxHashCreator.getHash() !== db.wwCache.config.inpxHash && db === this.db && !asyncExit.exiting) {
                log('inpx file: changes found on start, recreating DB');
                await this.recreateDb();
            }
        } catch (error) {
            log(LM_WARN, `Cannot check the library index: ${error.message}`);
        }
    }

    async openCatalogue(dbPath) {
        const config = this.config;
        const db = new (require('./DatabaseThread'))(config,error=>{
            log(LM_FATAL,error.message);
            asyncExit.exit(1);
        });
        if (config.rustServiceCacheEnabled!==false) require('./CatalogueServiceCache').CatalogueServiceCache.attach(db,dbPath);
        let searcher;
        try {
            const nativeConfig = path.join(dbPath,'catalogue.json');
            if (await fs.pathExists(nativeConfig)) {
                const metadata = await fs.readJson(nativeConfig);
                if (metadata?.format!==1 || !metadata.rustBookStoreGeneration || !metadata.rustLookupGeneration)
                    throw new Error('Invalid Rust catalogue header');
                await db.openNative(dbPath,metadata,config.dbCacheSize);
                searcher = new DbSearcher(config,db,dbPath);
                await searcher.init();
                await searcher.rustLookup.run(process=>process.query({op:'probe'}),()=>{throw new Error('Rust lookup is unavailable');});
                db.wwCache = {config:searcher.dbConfig};
                return {db,searcher};
            }
            await db.lock({dbPath, softLock:true, tableDefaults:{cacheSize:config.dbCacheSize}});
            const {executable,fileName}=require('./RustLookupIndex');
            const names=executable() && await fs.pathExists(path.join(dbPath,fileName)) ? ['author','series','title','word'] : [];
            if (names.length) db.deferNameTables(names,config.dbCacheSize);
            await db.openAll({exclude:['author_id','series_id','title_id','book','catalog_lookup',...names]});
            searcher = new DbSearcher(config, db, dbPath);
            await searcher.init();
            await db.configureBookStore(dbPath,searcher.dbConfig.rustBookStoreGeneration,config.dbCacheSize);
            db.wwCache = {config:searcher.dbConfig};
            return {db, searcher};
        } catch (error) {
            try {await searcher?.close();}
            finally {await db.unlock();}
            throw error;
        }
    }

    useCatalogue({db, searcher}) {
        this.db = db;
        this.dbSearcher = searcher;
        searcher.ratingIndex = new (require('./LibraryRatingIndex'))(this);
        searcher.isbnIndex = this.getIsbnIndex();
        this.resetLibraryAssetCaches();
        this.setMyState(ssNormal);
        log('Searcher DB ready');
        this.warmReviewIndexes();
        this.logServerStats();
    }

    recreateDb() {
        if (this.indexBoot && this.myState !== ssNormal) return this.indexBoot;
        if (this.indexRefresh) return this.indexRefresh;
        this.indexBootStarted = true;
        this.backupVault?.start();

        const controller = new AbortController();
        this.indexRefreshController = controller;
        this.wState?.set({updating:true, job:'', jobMessage:'Подготовка нового индекса', jobStep:0, jobStepCount:0, progress:0, recsLoaded:0});
        this.indexRefresh = (async() => {
            if (this.db && this.db.available !== false && this.dbSearcher) {
                await this.rebuildCatalogue(controller.signal);
            } else {
                this.setMyState(ssDbLoading);
                await this.closeDb();
                if (!controller.signal.aborted) await this.loadOrCreateDb(true, 0, controller.signal);
            }
            this.indexFailureAt = null;
        })().catch(error => {
            if (!controller.signal.aborted) {
                this.indexFailureAt = new Date().toISOString();
                log(LM_ERR, `Index update failed: ${error.message}`);
                if (!this.db) asyncExit.exit(1);
            }
        }).finally(() => {
            this.indexRefreshController = null;
            this.indexRefresh = null;
            this.wState?.set({updating:false, job:'', jobMessage:'', jobStep:0, jobStepCount:0, progress:0, recsLoaded:0});
        });
        return this.indexRefresh;
    }

    indexBuildConfig() {
        return {
            dataDir:this.config.dataDir, dbVersion:this.config.dbVersion, dbCacheSize:this.config.dbCacheSize,
            fullOptimization:this.config.fullOptimization, lowMemoryMode:this.config.lowMemoryMode,
            inpxFilterFile:this.config.inpxFilterFile, allowUnsafeFilter:this.config.allowUnsafeFilter,
            librarySources:getEnabledLibrarySources(this.config), converterPaths:this.config.converterPaths,
        };
    }

    async rebuildCatalogue(signal) {
        const dbPath = path.resolve(this.config.dataDir, 'db');
        const staging = `${dbPath}.building-${utils.randomHexString(8)}`;
        const previous = `${dbPath}.previous`;
        try {
            await require('./IndexBuilder').buildIndexInWorker(this.indexBuildConfig(), staging, dbPath, state => {
                this.wState?.set(state);
                if (state.job) log(`  ${state.job}`);
            }, signal);
            this.wState?.set({jobMessage:'Проверка нового индекса'});
            const next = await this.openCatalogue(staging);
            const nextHash = next.searcher.dbConfig.inpxHash;
            try {await next.searcher.close();}
            finally {await next.db.unlock();}

            const inpxFileHash = await this.inpxHashCreator.getInpxFileHash();
            if (nextHash !== await this.inpxHashCreator.getHash())
                throw new Error('Источники изменились во время индексации. Повторите обновление.');
            await fs.remove(previous);
            signal.throwIfAborted();

            this.setMyState(ssDbLoading, {jobMessage:'Переключение поискового индекса'});
            let movedPrevious = false, movedNext = false;
            try {
                await this.closeDb();
                await fs.rename(dbPath, previous);
                movedPrevious = true;
                await fs.rename(staging, dbPath);
                movedNext = true;
                this.useCatalogue(await this.openCatalogue(dbPath));
                this.inpxFileHash = inpxFileHash;
            } catch (error) {
                if (movedNext) await fs.rename(dbPath, staging);
                if (movedPrevious) await fs.rename(previous, dbPath);
                this.useCatalogue(await this.openCatalogue(dbPath));
                throw new Error(`${error.message}; restored previous catalogue`, {cause:error});
            }
            await fs.remove(previous).catch(error => log(LM_WARN, `Previous index cleanup failed: ${error.message}`));
        } finally {
            await fs.remove(staging).catch(error => log(LM_WARN, `Staging index cleanup failed: ${error.message}`));
        }
    }

    resetLibraryAssetCaches() {
        this.libraryAssetGeneration = (this.libraryAssetGeneration || 0) + 1;
        this.discoveryCache?.clear();
        this.discoveryInFlight = new Map();
        this.discoveryDiskCache = null;
        this.discoveryDiskCacheLoading = null;
        this.fblibraryArchives = {};
        this.authorInfoCache?.close?.();
        this.authorInfoCache = new (require('./MemoryCache').MemoryCache)({bytes:8 * 1024 ** 2, entries:256});
        this.authorInfoArchives = null;
        this.authorPictureArchives = null;
        this.authorToArchive = null;
        clearTimeout(this.authorArchiveLease?.timer);
        this.authorArchiveLease = {users:0, job:null};
        for (const state of this.reviewArchiveStates?.values() || []) clearTimeout(state.idleTimer);
        this.reviewArchiveStates = new Map();
        this.preparedBookSizes = new Map();
        this.libraryDirListings = new Map();
    }

    //Чтение папок библиотеки на сетевом диске медленное, а параллельные чтения
    //выполняются по очереди. Кэшируем список файлов до сброса кэшей библиотеки.
    readLibraryDirCached(dir) {
        if (!this.libraryDirListings)
            this.libraryDirListings = new Map();

        const listings = this.libraryDirListings;
        let listing = listings.get(dir);
        if (!listing || listing.expiresAt <= Date.now()) {
            listing = {expiresAt:Infinity};
            listing.promise = fs.readdir(dir).then(names => {
                if (!names.length) listing.expiresAt = Date.now() + 1000;
                return names;
            }).catch((e) => {
                if (e.code === 'ENOENT' || e.code === 'ENOTDIR') {
                    listing.expiresAt = Date.now() + 1000;
                    return [];
                }
                if (listings.get(dir) === listing) listings.delete(dir);
                throw e;
            });
            listings.set(dir, listing);
        }

        return listing.promise;
    }

    async dbConfig() {
        this.checkMyState();

        const db = this.db;
        if (!db.wwCache.config) {
            const rows = await db.select({table: 'config'});
            const config = {};

            for (const row of rows) {
                config[row.id] = row.value;
            }

            db.wwCache.config = config;
        }

        return db.wwCache.config;
    }

    getCatalogDiscovery() {
        this.checkMyState();
        if (!this.catalogDiscovery) this.catalogDiscovery = new (require('./CatalogDiscovery'))(this);
        return this.catalogDiscovery;
    }

    getTelegramBot() {
        if (!this.telegramBot) this.telegramBot = new (require('./TelegramBot'))(this);
        return this.telegramBot;
    }

    async telegramBotAccount(userId, token, operation, options = {}) {
        const user = await this.requireAuthorizedUser(userId, token);
        return this.getTelegramBot().account(user, operation, options);
    }

    async resolveGenreFilter(userId = '', profileAccessToken = '', profileProof = undefined) {
        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        if (!this.readingListStore || typeof this.readingListStore.getUser !== 'function')
            return profileGenreFilter.emptyFilter();
        const owner = await this.getProfileSessionUser(profileAccessToken, profileProof);
        let user = await this.readingListStore.getUser(owner || userId);
        if (!owner && (user?.id !== userId || user?.isAdmin || user?.passwordHash || user?.profileTotp || user?.otpRequired))
            user = null;
        if (!user || user.blocked) {
            try {
                user = await this.readingListStore.getUser('default');
            } catch (e) {
                user = null;
            }
        }
        return profileGenreFilter.normalizeFilter(user?.genreFilter, {isAdmin: !!user?.isAdmin});
    }

    withGenreRestriction(query = {}, restriction = null) {
        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        if (!profileGenreFilter.isActive(restriction))
            return query;
        const copy = Object.assign({}, query);
        copy[DbSearcher.profileGenreFilterKey] = restriction;
        return copy;
    }

    async assertBookAllowedForFilter(bookUid, restriction = null) {
        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        if (!profileGenreFilter.isActive(restriction))
            return;
        const book = await this.getBookRecordByUid(bookUid);
        if (book && !profileGenreFilter.allowsBook(restriction, book))
            throw new Error(profileGenreFilter.RESTRICTED_BOOK_ERROR);
    }

    async search(from, query, restriction = null) {
        this.checkMyState();

        const result = await this.dbSearcher.search(from, this.withGenreRestriction(query, restriction));
        await this.applyMetadataOverridesToSearchResult(result);

        const config = await this.dbConfig();
        result.inpxHash = (config.inpxHash ? config.inpxHash : '');

        return result;
    }

    async bookSearch(query, restriction = null) {
        this.checkMyState();

        const result = await this.dbSearcher.bookSearch(this.withGenreRestriction(query, restriction));
        await this.applyMetadataOverridesToSearchResult(result);

        const config = await this.dbConfig();
        result.inpxHash = (config.inpxHash ? config.inpxHash : '');

        return result;
    }

    async opdsQuery(from, query, restriction = null) {
        this.checkMyState();

        return await this.dbSearcher.opdsQuery(from, this.withGenreRestriction(query, restriction));
    }

    async getAuthorBookList(authorId, author, query = {}, restriction = null) {
        this.checkMyState();
        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        const result = await this.dbSearcher.getAuthorBookList(authorId, author, this.withGenreRestriction(query, restriction));
        if (profileGenreFilter.isActive(restriction) && Array.isArray(result?.books))
            result.books = result.books.filter(book => profileGenreFilter.allowsBook(restriction, book));
        await this.applyMetadataOverridesToSearchResult(result);
        return result;
    }

    async getAuthorSeriesList(authorId, query = {}, restriction = null) {
        this.checkMyState();

        return await this.dbSearcher.getAuthorSeriesList(authorId, this.withGenreRestriction(query, restriction));
    }

    async getSeriesBookList(series, query = {}, restriction = null) {
        this.checkMyState();
        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        const result = await this.dbSearcher.getSeriesBookList(series, this.withGenreRestriction(query, restriction));
        // Restored series groups can still contain deleted records even with del=0.
        if (String(query.del) === '0' && Array.isArray(result?.books))
            result.books = result.books.filter(book => !Number(book.del));
        if (profileGenreFilter.isActive(restriction) && Array.isArray(result?.books))
            result.books = result.books.filter(book => profileGenreFilter.allowsBook(restriction, book));
        await this.applyMetadataOverridesToSearchResult(result);
        return result;
    }

    async getGenreTree(restriction = null) {
        this.checkMyState();

        const config = await this.dbConfig();

        let result;
        const db = this.db;
        if (!db.wwCache.genreTree) {
            const genres = _.cloneDeep(genreTree);
            const last = genres[genres.length - 1];

            const genreValues = new Set();
            for (const section of genres) {
                for (const g of section.value)
                    genreValues.add(g.value);
            }

            //добавим к жанрам те, что нашлись при парсинге
            const genreParsed = new Set();
            const values = await this.dbSearcher.facetValues('genre');
            for (const value of values) {
                genreParsed.add(value);

                if (!genreValues.has(value))
                    last.value.push({name:value,value});
            }

            //уберем те, которые не нашлись при парсинге
            for (let j = 0; j < genres.length; j++) {
                const section = genres[j];
                for (let i = 0; i < section.value.length; i++) {
                    const g = section.value[i];
                    if (!genreParsed.has(g.value))
                        section.value.splice(i--, 1);
                }

                if (!section.value.length)
                    genres.splice(j--, 1);
            }

            // langs
            const langs = await this.dbSearcher.facetValues('lang');

            // exts
            const exts = await this.dbSearcher.facetValues('ext');

            result = {
                genreTree: genres,
                langList: langs,
                extList: exts,
                inpxHash: (config.inpxHash ? config.inpxHash : ''),
            };

            db.wwCache.genreTree = result;
        } else {
            result = db.wwCache.genreTree;
        }

        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        if (profileGenreFilter.isActive(restriction)) {
            return {
                ...result,
                genreTree: profileGenreFilter.filterGenreTree(restriction, result.genreTree),
            };
        }

        return result;
    }

    async getGenreMap() {
        this.checkMyState();

        let result;
        const db = this.db;
        if (!db.wwCache.genreMap) {
            const genreTree = await this.getGenreTree();

            result = new Map();
            for (const section of genreTree.genreTree) {
                for (const g of section.value)
                    result.set(g.value, g.name);
            }

            db.wwCache.genreMap = result;
        } else {
            result = db.wwCache.genreMap;
        }

        return result;
    }

    getDiscoveryConfig(options = {}) {
        const discovery = Object.assign({
            enabled: true,
            shelfLimit: 8,
            externalSource: 'none',
            externalLimit: 8,
            externalUrl: '',
            externalName: '',
            externalTtlMinutes: 1440,
            externalBrowseUrl: '',
            externalBrowseName: '',
        }, this.config.discovery || {}, this.sharedDiscoveryConfig || {}, options || {});

        discovery.enabled = (discovery.enabled !== false);
        discovery.shelfLimit = Math.max(1, Math.min(parseInt(discovery.shelfLimit, 10) || 8, 24));
        discovery.externalLimit = Math.max(1, Math.min(parseInt(discovery.externalLimit, 10) || discovery.shelfLimit, 120));
        discovery.externalSource = String(discovery.externalSource || 'none').trim().toLowerCase();
        if (discovery.externalSource && discovery.externalSource !== 'none')
            discovery.externalSource = 'web-page';
        discovery.externalUrl = String(discovery.externalUrl || '').trim();
        discovery.externalName = String(discovery.externalName || '').trim();
        discovery.externalTtlMinutes = Math.max(1440, Math.min(parseInt(discovery.externalTtlMinutes, 10) || 1440, 10080));
        discovery.externalBrowseUrl = sanitizeExternalBrowseUrl(discovery.externalUrl, discovery.externalBrowseUrl || '');
        discovery.externalBrowseName = (discovery.externalBrowseUrl ? String(discovery.externalBrowseName || '').trim() : '');

        return discovery;
    }

    async getSharedDiscoveryConfig() {
        this.sharedDiscoveryConfig = await this.readingListStore.getSharedDiscoveryConfig();
        return _.cloneDeep(this.sharedDiscoveryConfig);
    }

    async getDiscoveryConfigForRequest(options = {}) {
        await this.getSharedDiscoveryConfig();
        const requestOptions = Object.fromEntries(Object.entries(options || {}).filter(([, value]) => value !== undefined));
        const hasAdminExternalOverrides = (
            Object.prototype.hasOwnProperty.call(requestOptions, 'externalSource')
            || Object.prototype.hasOwnProperty.call(requestOptions, 'externalName')
            || Object.prototype.hasOwnProperty.call(requestOptions, 'externalUrl')
            || Object.prototype.hasOwnProperty.call(requestOptions, 'externalTtlMinutes')
        );

        if (!hasAdminExternalOverrides)
            return this.getDiscoveryConfig(requestOptions);

        try {
            await this.requireAdmin(requestOptions.userId, requestOptions.profileAccessToken);
        } catch (e) {
            delete requestOptions.externalSource;
            delete requestOptions.externalName;
            delete requestOptions.externalUrl;
            delete requestOptions.externalTtlMinutes;
        }

        return this.getDiscoveryConfig(requestOptions);
    }

    discoveryMemoryCache() {
        const {MemoryCache} = require('./MemoryCache');
        if (!(this.discoveryCache instanceof MemoryCache)) {
            this.discoveryCache?.close?.();
            this.discoveryCache = new MemoryCache({bytes:discoveryCacheBytes, entries:256, ttl:discoveryCacheTtl});
        }
        return this.discoveryCache;
    }

    async rememberDiscovery(key, loader, ttl = discoveryCacheTtl) {
        const cache = this.discoveryMemoryCache(), generation = this.libraryAssetGeneration;
        const cached = cache.get(key);
        if (cached && Date.now() - cached.time < ttl)
            return _.cloneDeep(cached.value);

        if(!this.discoveryInFlight)this.discoveryInFlight=new Map();
        const jobs = this.discoveryInFlight;
        let pending=jobs.get(key);
        if(!pending){
            pending=Promise.resolve().then(loader).then(value=>{
                if (generation === this.libraryAssetGeneration)
                    cache.set(key,{time:Date.now(),value:_.cloneDeep(value)});
                return value;
            });
            jobs.set(key,pending);
            pending.then(()=>{if(jobs.get(key)===pending)jobs.delete(key);},()=>{if(jobs.get(key)===pending)jobs.delete(key);});
        }
        return _.cloneDeep(await pending);
    }

    getDiscoveryAgeLabel(dateValue = '') {
        const time = Date.parse(String(dateValue || ''));
        if (!Number.isFinite(time))
            return '';

        const diffDays = Math.max(0, Math.floor((Date.now() - time) / 86400000));
        if (diffDays <= 0)
            return 'Добавлена сегодня';
        if (diffDays === 1)
            return 'Добавлена 1 день назад';
        if (diffDays < 5)
            return `Добавлена ${diffDays} дня назад`;
        return `Добавлена ${diffDays} дней назад`;
    }

    getDiscoveryMatchLabel(kind = '') {
        switch (String(kind || '').trim()) {
            case 'exact':
                return 'Точное совпадение';
            case 'title-author':
                return 'Совпадение по названию и автору';
            case 'title':
                return 'Совпадение по названию';
            case 'title-partial':
                return 'Частичное совпадение по названию';
            case 'missing-local':
                return 'Нет в локальной библиотеке';
            case 'genre':
                return 'Жанр внешнего каталога';
            default:
                return 'Совпадение с внешней витриной';
        }
    }

    decorateDiscoveryBook(book = {}, options = {}) {
        const result = Object.assign({}, book);
        const reasons = [];
        const mode = String(options.mode || '').trim();
        const popularityInfo = (options.popularityInfo && typeof(options.popularityInfo) === 'object' ? options.popularityInfo : null);

        if (mode === 'newest') {
            const ageLabel = this.getDiscoveryAgeLabel(book.date);
            if (ageLabel)
                reasons.push(ageLabel);
        } else if (mode === 'popular') {
            if (popularityInfo) {
                const hasReaderActivity = (
                    popularityInfo.progressCount > 0
                    || popularityInfo.listCount > 0
                    || popularityInfo.finishedCount > 0
                );
                if (hasReaderActivity)
                    reasons.push('Популярно у читателей');
            }
            if (book.librate)
                reasons.push(`Оценка библиотеки ${book.librate}/5`);
        }

        if (options.discoverySource) {
            const matchLabel = this.getDiscoveryMatchLabel(options.matchKind);
            if (options.matchKind === 'missing-local')
                reasons.unshift(`${options.discoverySource} · ${matchLabel}`);
            else
                reasons.unshift(`Источник ${options.discoverySource} · ${matchLabel}`);
        }

        result.discoveryReason = reasons.join(' · ');
        return result;
    }
    async getDiscoveryDiskCache() {
        if (this.discoveryDiskCache) return this.discoveryDiskCache;
        if (this.discoveryDiskCacheLoading) return this.discoveryDiskCacheLoading;
        this.discoveryDiskCacheFile = path.join(this.config.dataDir, 'discovery-cache.json');
        const generation = this.libraryAssetGeneration;
        const load = (async() => {
            let cache = Object.create(null);
            try {
                if ((await fs.stat(this.discoveryDiskCacheFile)).size <= discoveryCacheBytes) {
                    const parsed = JSON.parse(await fs.readFile(this.discoveryDiskCacheFile, 'utf8'));
                    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) cache = parsed;
                }
            } catch (_) { /* A cache is regenerable, including a legacy oversized file. */ }
            this.pruneDiscoveryDiskCache(cache);
            if (generation === this.libraryAssetGeneration) this.discoveryDiskCache = cache;
            return cache;
        })();
        this.discoveryDiskCacheLoading = load;
        try {return await load;} finally {if (this.discoveryDiskCacheLoading === load) this.discoveryDiskCacheLoading = null;}
    }

    pruneDiscoveryDiskCache(cache = this.discoveryDiskCache, namespace = '') {
        if (!cache) return;
        const {sizeOf} = require('./MemoryCache');
        let bytes = 0, encodedBytes = 2, count = 0;
        const entries = Object.entries(cache).sort((a,b) => (Number(b[1]?.time) || 0) - (Number(a[1]?.time) || 0));
        for (const [key, item] of entries) {
            const ttl = Math.max(1000, Math.min(7 * discoveryStaleGrace, Number(item?.ttl) || 7 * discoveryStaleGrace));
            let memory = 0, encoded = 0;
            try {
                memory = sizeOf(item, discoveryCacheBytes) + sizeOf(key);
                if (memory <= discoveryCacheBytes) encoded = Buffer.byteLength(JSON.stringify({[key]:item}));
            } catch (_) { /* Drop malformed imported cache values. */ }
            if (!item || !Number.isFinite(item.time) || item.time > Date.now() || Date.now() - item.time >= ttl + discoveryStaleGrace
                || (namespace && !key.startsWith(namespace)) || !encoded || count >= 256
                || bytes + memory > discoveryCacheBytes || encodedBytes + encoded > discoveryCacheBytes) {
                delete cache[key]; continue;
            }
            bytes += memory; encodedBytes += encoded; count++;
        }
    }

    async saveDiscoveryDiskCache() {
        if (!this.discoveryDiskCacheFile)
            this.discoveryDiskCacheFile = path.join(this.config.dataDir, 'discovery-cache.json');
        this.pruneDiscoveryDiskCache();
        const generation = this.libraryAssetGeneration;
        await withFileTransaction(this.discoveryDiskCacheFile, () => {
            if (generation !== this.libraryAssetGeneration) return;
            return require('./FilePersistence').writeFileAtomic(this.discoveryDiskCacheFile, JSON.stringify(this.discoveryDiskCache || {}));
        });
    }

    async rememberPersistedDiscovery(key, loader, ttl = discoveryCacheTtl, options = {}) {
        const forceRefresh = !!(options && options.forceRefresh);
        const memory = this.discoveryMemoryCache(), generation = this.libraryAssetGeneration;
        const cached = memory.get(key);
        if (!forceRefresh && cached && Date.now() - cached.time < ttl)
            return _.cloneDeep(cached.value);

        const diskCache = await this.getDiscoveryDiskCache();
        const namespace = String(key).match(/^discovery:[^:]*:/)?.[0] || '';
        this.pruneDiscoveryDiskCache(diskCache, namespace);
        const persisted = diskCache[key];
        if (!forceRefresh && persisted && Date.now() - persisted.time < ttl) {
            if (generation === this.libraryAssetGeneration)
                memory.set(key, {time: persisted.time, value: _.cloneDeep(persisted.value)});
            return _.cloneDeep(persisted.value);
        }

        try {
            if (!this.discoveryInFlight) this.discoveryInFlight = new Map();
            const jobs = this.discoveryInFlight, jobKey = `persisted:${key}`;
            if (!jobs.has(jobKey)) {
                const job = Promise.resolve().then(loader).finally(() => {if (jobs.get(jobKey) === job) jobs.delete(jobKey);});
                jobs.set(jobKey, job);
            }
            const value = await jobs.get(jobKey);
            const time = Date.now();
            if (generation === this.libraryAssetGeneration) {
                memory.set(key, {time, value: _.cloneDeep(value)});
                diskCache[key] = {time, ttl, value: _.cloneDeep(value)};
                this.pruneDiscoveryDiskCache(diskCache, namespace);
                await this.saveDiscoveryDiskCache();
            }
            return _.cloneDeep(value);
        } catch(e) {
            const fallback = cached || persisted;
            if (fallback && generation === this.libraryAssetGeneration && Date.now() - fallback.time < ttl + discoveryStaleGrace) {
                const value = _.cloneDeep(fallback.value);
                if (value && typeof(value) === 'object') {
                    value.discoveryStale = true;
                    value.discoveryRefreshError = e.message;
                }
                return value;
            }
            throw e;
        }
    }

    async buildDiscoveryPopularityMap() {
        let data = null;
        try {
            data = await this.readingListStore.load();
        } catch(e) {
            return {};
        }

        const result = {};
        const addScore = (bookUid, patch = {}) => {
            const normalizedBookUid = this.readingListStore.normalizeBookUid(bookUid);
            if (!normalizedBookUid)
                return;

            if (!result[normalizedBookUid]) {
                result[normalizedBookUid] = {
                    score: 0,
                    progressCount: 0,
                    listCount: 0,
                    finishedCount: 0,
                };
            }

            const target = result[normalizedBookUid];
            target.score += Number(patch.score || 0);
            target.progressCount += Number(patch.progressCount || 0);
            target.listCount += Number(patch.listCount || 0);
            target.finishedCount += Number(patch.finishedCount || 0);
        };

        for (const user of (Array.isArray(data.users) ? data.users : [])) {
            const progressMap = (user && user.readerProgress && typeof(user.readerProgress) === 'object' ? user.readerProgress : {});
            for (const [bookUid, progress] of Object.entries(progressMap)) {
                const percent = Number(progress && progress.percent);
                let score = 8;
                if (percent >= 0.15)
                    score += 8;
                if (percent >= 0.5)
                    score += 12;
                if (percent >= 0.95)
                    score += 18;

                addScore(bookUid, {
                    score,
                    progressCount: 1,
                    finishedCount: (percent >= 0.95 ? 1 : 0),
                });
            }
        }

        for (const list of (Array.isArray(data.lists) ? data.lists : [])) {
            const entries = this.readingListStore.normalizeEntries(list.books);
            for (const entry of entries) {
                addScore(entry.bookUid, {
                    score: (entry.read ? 14 : 6),
                    listCount: 1,
                    finishedCount: (entry.read ? 1 : 0),
                });
            }
        }

        return result;
    }

    async selectDiscoveryBookWindows(mode, limit, daysWindows = [], popularityMap = {}, popularLimit = 0, now = Date.now()) {
        const db = this.db;
        const generation = this.libraryAssetGeneration;
        const selection = require('./DiscoverySelection');
        const scores = Object.fromEntries(Object.entries(popularityMap).map(([uid, activity]) => [uid, activity.score]));
        if (mode === 'newest' && daysWindows.length) {
            let indexed;
            try {
                indexed = await require('./RustShelfIndex').selectShelfBooks(db, this.dbSearcher?.dbConfig, {
                    nowMs:now, daysWindows, newestLimit:limit, popularLimit, scores,
                },{directory:this.dbSearcher?.dbPath});
            } catch (error) {
                if (resourceRuntime.signal()?.aborted) throw error;
                this.checkLibraryAssetState(generation, db);
                this.addAdminEvent('warn', 'search', 'Ошибка запроса к Rust-индексу полок. Используется каталог JembaDB.', {
                    reason:String(error.code || error.message).slice(0, 300),
                });
            }
            if (indexed) {
                this.checkLibraryAssetState(generation, db);
                return indexed;
            }
        }
        const rows = await require('./CatalogueScan').scanBooks(db, (scanLoop,loadSelected) => `
                const mode = ${db.esc(mode)};
                const limit = ${db.esc(limit)};
                const daysWindows = ${db.esc(daysWindows)};
                const scores = ${db.esc(scores)};
                const selectBest = ${selection.selectDiverseBestSource};
                const dedupeKey = ${selection.copyKey.toString()};
                const rowQuality = ${selection.rowQuality.toString()};
                const pickBetterRow = (current, next) => {
                    if (next.quality !== current.quality)
                        return (next.quality > current.quality ? next : current);
                    return (next.id < current.id ? next : current);
                };
                const rankingFields = (row) => ({
                    key:dedupeKey(row), id:row.id, _uid:row._uid, author:row.author, title:row.title, series:row.series,
                    date:row.date, librate:row.librate, quality:rowQuality(row),
                });
                const loadSelected = async (selected) => {
                    ${loadSelected}
                };

                const deduped = new Map();
                const buckets = daysWindows.map(() => []);
                const now = ${db.esc(now)};
                const dateBuckets = new Map();
                const bucketFor = (date) => {
                    let bucket = dateBuckets.get(date);
                    if (bucket === undefined) {
                        const age = Math.floor((now - Date.parse(date)) / 86400000);
                        bucket = daysWindows.findIndex(days => age >= 0 && age <= days);
                        if (dateBuckets.size < 4096) dateBuckets.set(date, bucket);
                    }
                    return bucket;
                };
                const remember = (groups, row) => {
                    const existing = groups.get(row.key);
                    groups.set(row.key, existing ? pickBetterRow(existing, row) : row);
                };
                const popularLimit = ${db.esc(popularLimit)};
                const popular = popularLimit ? new Map() : null;
                let visited = 0;
                ${scanLoop}
                    if (++visited % 1024 === 0)
                        await new Promise(resolve => setImmediate(resolve));
                    if (!row || row.del || !row.title)
                        continue;
                    const isPopular = row.librate > 0 || scores[row._uid] > 0;
                    if (mode === 'popular' && !isPopular)
                        continue;
                    const bucket = buckets.length ? bucketFor(row.date) : -1;
                    const isNewest = row.date && (!daysWindows.length || bucket !== -1);
                    if (mode === 'newest' && !isNewest && !(popular && isPopular))
                        continue;

                    const ranked = rankingFields(row);
                    if (popular && isPopular)
                        remember(popular, ranked);
                    if (buckets.length) {
                        if (isNewest) buckets[bucket].push(ranked);
                    } else {
                        remember(deduped, ranked);
                    }
                }

                const compare = (ranking, a, b) => {
                    if (ranking === 'popular') {
                        const popularityCmp = (scores[b._uid] || 0) - (scores[a._uid] || 0);
                        if (popularityCmp)
                            return popularityCmp;
                        const rateCmp = (b.librate || 0) - (a.librate || 0);
                        if (rateCmp)
                            return rateCmp;
                        const dateCmp = String(b.date || '').localeCompare(String(a.date || ''));
                        if (dateCmp)
                            return dateCmp;
                    } else {
                        const dateCmp = String(b.date || '').localeCompare(String(a.date || ''));
                        if (dateCmp)
                            return dateCmp;
                        const rateCmp = (b.librate || 0) - (a.librate || 0);
                        if (rateCmp)
                            return rateCmp;
                    }

                    let cmp = (a.author || '').localeCompare(b.author || '', 'ru');
                    if (cmp === 0)
                        cmp = (a.title || '').localeCompare(b.title || '', 'ru');
                    if (cmp === 0)
                        cmp = a.id - b.id;
                    return cmp;
                };
                if (!buckets.length)
                    return [await loadSelected(selectBest(deduped, compare.bind(null, mode), limit))];

                const seen = new Set(), windows = [];
                for (let index = 0; index < buckets.length; index++) {
                    await new Promise(resolve => setImmediate(resolve));
                    deduped.clear();
                    // Windows are cumulative. Exclude earlier picks before choosing
                    // the best copy, so another copy can still win a wider window.
                    for (let bucket = 0; bucket <= index; bucket++) {
                        for (const row of buckets[bucket]) {
                            if (++visited % 4096 === 0)
                                await new Promise(resolve => setImmediate(resolve));
                            if (!seen.has(row._uid))
                                remember(deduped, row);
                        }
                    }
                    const selected = selectBest(deduped, compare.bind(null, mode), limit);
                    for (const row of selected)
                        seen.add(row._uid);
                    windows.push(await loadSelected(selected));
                }
                if (popular)
                    windows.push(await loadSelected(selectBest(popular, compare.bind(null, 'popular'), popularLimit)));
                return windows;
            `,{fields:['id','_uid','author','title','series','serno','date','librate','del','sourceId','libid','folder','file','ext','insno','size']});

        this.checkLibraryAssetState(generation, db);
        return rows[0].rawResult;
    }

    parseExternalFeedItemsFromNextData(html = '', sourceUrl = '', limit = 8) {
        const nextDataMatch = String(html || '').match(/<script id="__NEXT_DATA__" type="application\/json">([\s\S]*?)<\/script>/i);
        if (!nextDataMatch)
            return [];

        let nextData = null;
        try {
            nextData = JSON.parse(nextDataMatch[1]);
        } catch (e) {
            return [];
        }

        let initialState = ((((nextData || {}).props || {}).pageProps || {}).initialState || {});
        if (typeof initialState === 'string') {
            try {
                initialState = JSON.parse(initialState || '{}');
            } catch (e) {
                initialState = {};
            }
        }

        const queries = (((initialState || {}).rtkqApi || {}).queries || {});
        const candidates = [];
        const collectRows = (value, result = []) => {
            if (!value)
                return result;

            if (Array.isArray(value)) {
                if (value.some(item => item && typeof item === 'object' && (item.title || item.name) && (item.url || item.link)))
                    result.push(value);

                for (const item of value) {
                    if (item && typeof item === 'object')
                        collectRows(item, result);
                }

                return result;
            }

            if (typeof value === 'object') {
                for (const nestedValue of Object.values(value))
                    collectRows(nestedValue, result);
            }

            return result;
        };

        for (const query of Object.values(queries)) {
            const rowGroups = collectRows((query || {}).data || {});
            for (const rows of rowGroups) {
                for (const item of rows) {
                    if (!item || (!item.title && !item.name) || (!item.url && !item.link))
                        continue;

                    const itemUrl = toAbsoluteExternalUrl(sourceUrl, item.url || item.link);
                    const itemKind = getExternalItemKind(sourceUrl, itemUrl);
                    if (!itemKind)
                        continue;

                    const authors = Array.isArray(item.authors)
                        ? item.authors
                            .map(author => decodeExternalText(author && typeof author === 'object' ? author.name : author))
                            .filter(Boolean)
                        : [];

                    const cover = item.cover_url
                        || (((item.cover || {}).large) || ((item.cover || {}).small))
                        || (((item.picture || {}).large) || ((item.picture || {}).small))
                        || (((item.image || {}).large) || ((item.image || {}).small))
                        || item.image
                        || '';

                    candidates.push({
                        kind: itemKind,
                        title: decodeExternalText(item.title || item.name),
                        author: decodeExternalText(authors.join(', ') || getPrimaryDiscoveryAuthor(item.persons)),
                        url: itemUrl,
                        cover: toAbsoluteExternalUrl(sourceUrl, cover),
                        rating: (((item.rating || {}).rated_avg) || item.rating || 0),
                        isBestseller: !!(
                            ((item.labels || {}).is_bestseller)
                            || ((item.labels || {}).is_sales_hit)
                            || ((item.specialTypes || {}).best)
                            || ((item.specialTypes || {}).bestseller)
                        ),
                        isNew: !!(
                            ((item.labels || {}).is_new)
                            || ((item.specialTypes || {}).new)
                            || ((item.specialTypes || {}).soon)
                        ),
                    });
                }
            }
        }

        return dedupeExternalFeedItems(candidates, Math.max(limit * 3, limit));
    }

    parseLitresFeedItemsFromHtml(html = '', sourceUrl = '', limit = 8) {
        const coverByUrl = new Map();
        const bookPathByUrl = new Map();
        const flags = buildExternalFlagsByUrl(sourceUrl);
        const normalizedHtml = String(html || '');

        for (const match of normalizedHtml.matchAll(/<a[^>]+href="((?:\/|https:\/\/www\.litres\.ru\/)book\/[^"]+\/?)"[^>]*>[\s\S]*?<img[^>]+(?:data-src|src)="([^"]+)"[^>]*>/gi)) {
            const bookUrl = toAbsoluteExternalUrl(sourceUrl, match[1]);
            const coverUrl = toAbsoluteExternalUrl(sourceUrl, match[2]);
            if (bookUrl && coverUrl && !coverByUrl.has(bookUrl))
                coverByUrl.set(bookUrl, coverUrl);
        }

        const items = [];
        let lastBook = null;

        for (const match of normalizedHtml.matchAll(/<a[^>]+href="((?:\/|https:\/\/www\.litres\.ru\/)(?:book|author)\/[^"]+\/?)"[^>]*>([\s\S]*?)<\/a>/gi)) {
            const href = toAbsoluteExternalUrl(sourceUrl, match[1]);
            const text = stripExternalHtml(match[2]);
            if (!href)
                continue;

            if (/\/book\//i.test(href)) {
                if (!text)
                    continue;

                const item = {
                    kind: 'book',
                    title: text,
                    author: '',
                    url: href,
                    cover: (coverByUrl.get(href) || ''),
                    rating: 0,
                    isBestseller: flags.isBestseller,
                    isNew: flags.isNew,
                };

                items.push(item);
                lastBook = item;
                bookPathByUrl.set(href, item);
                if (items.length >= Math.max(limit * 3, limit))
                    break;
                continue;
            }

            if (/\/author\//i.test(href) && lastBook && !lastBook.author && text)
                lastBook.author = text;
        }

        return dedupeExternalFeedItems(items, Math.max(limit * 3, limit));
    }

    parseJsonLdProductFeedItems(html = '', sourceUrl = '', limit = 8) {
        const items = [];
        const flags = buildExternalFlagsByUrl(sourceUrl);
        const scriptMatches = String(html || '').matchAll(/<script[^>]*type="application\/ld\+json"[^>]*>([\s\S]*?)<\/script>/gi);

        for (const match of scriptMatches) {
            const raw = String(match[1] || '').trim();
            if (!raw)
                continue;

            let data = null;
            try {
                data = JSON.parse(raw);
            } catch (e) {
                continue;
            }

            const queue = (Array.isArray(data) ? [...data] : [data]);
            while (queue.length) {
                const node = queue.shift();
                if (!node || typeof node !== 'object')
                    continue;

                const type = String(node['@type'] || '').trim();
                if (type === 'Product') {
                    const title = decodeExternalText(node.name || ((node.offers || {}).name) || '');
                    const url = toAbsoluteExternalUrl(sourceUrl, ((node.offers || {}).url) || node.url || '');
                    const image = Array.isArray(node.image) ? node.image[0] : node.image;
                    if (title && url) {
                        items.push({
                            kind: 'book',
                            title,
                            author: decodeExternalText(((node.author || {}).name) || node.author || ''),
                            url,
                            cover: toAbsoluteExternalUrl(sourceUrl, image || ((node.offers || {}).image) || ''),
                            rating: 0,
                            isBestseller: flags.isBestseller,
                            isNew: flags.isNew,
                        });
                    }
                }

                for (const value of Object.values(node)) {
                    if (Array.isArray(value))
                        queue.push(...value);
                    else if (value && typeof value === 'object')
                        queue.push(value);
                }
            }
        }

        return dedupeExternalFeedItems(items, Math.max(limit * 3, limit));
    }

    parseMifFeedItemsFromHtml(html = '', sourceUrl = '', limit = 8) {
        const items = [];
        const flags = buildExternalFlagsByUrl(sourceUrl);
        const normalizedHtml = String(html || '');

        for (const match of normalizedHtml.matchAll(/<div[^>]+class="[^"]*lego-book[^"]*"[\s\S]{0,5000}?<a href="([^"]*\/catalog\/product\/[^"]+)"[^>]*>[\s\S]{0,2500}?<(?:img|source)[^>]+(?:data-original|src)="([^"]+)"[\s\S]{0,2500}?<div class="lego-book__cover-loading-title">([\s\S]{0,400}?)<\/div>/gi)) {
            const titleBlock = match[3] || '';
            const titleParts = Array.from(titleBlock.matchAll(/<p>([\s\S]*?)<\/p>/gi))
                .map(item => stripExternalHtml(item[1]))
                .filter(Boolean);

            const title = decodeExternalText(titleParts[0] || '');
            const author = decodeExternalText(titleParts[1] || '');
            const url = toAbsoluteExternalUrl(sourceUrl, match[1]);
            const cover = toAbsoluteExternalUrl(sourceUrl, match[2]);
            if (!title || !url)
                continue;

            items.push({
                title,
                author,
                url,
                cover,
                rating: 0,
                isBestseller: flags.isBestseller,
                isNew: flags.isNew || /Новинка/.test(titleBlock),
            });

            if (items.length >= Math.max(limit * 3, limit))
                break;
        }

        return dedupeExternalFeedItems(items, Math.max(limit * 3, limit));
    }

    parseAlpinaFeedItemsFromHtml(html = '', sourceUrl = '', limit = 8) {
        const items = [];
        const flags = buildExternalFlagsByUrl(sourceUrl);
        const normalizedHtml = String(html || '');

        for (const match of normalizedHtml.matchAll(/data-book-name="([^"]+)"[\s\S]{0,4000}?<a href="([^"]*\/catalog\/book-[^"]+\/)"[\s\S]{0,2500}?<(?:img|source)[^>]+(?:data-src|src)="([^"]+)"[\s\S]{0,2500}?<div class="book-item-authors[\s\S]{0,2000}?<\/div>/gi)) {
            const block = match[0];
            const title = decodeExternalText(match[1]);
            const url = toAbsoluteExternalUrl(sourceUrl, match[2]);
            const cover = toAbsoluteExternalUrl(sourceUrl, match[3]);
            const authors = [];

            for (const authorMatch of block.matchAll(/book-item-authors__item[\s\S]{0,300}?<span[^>]*itemprop="name"[^>]*>([\s\S]*?)<\/span>/gi)) {
                const author = stripExternalHtml(authorMatch[1]);
                if (author)
                    authors.push(author);
            }

            if (!title || !url)
                continue;

            items.push({
                title,
                author: authors.join(', '),
                url,
                cover,
                rating: 0,
                isBestseller: flags.isBestseller || /book-item-labels__item[^>]*>[\s\S]*?Бестселлер/i.test(block),
                isNew: flags.isNew || /book-item-labels__item[^>]*>[\s\S]*?Новинка/i.test(block),
            });

            if (items.length >= Math.max(limit * 3, limit))
                break;
        }

        return dedupeExternalFeedItems(items, Math.max(limit * 3, limit));
    }

    async fetchExternalFeedItems(limit = 8, url = '') {
        const sourceUrl = String(url || '').trim();
        if (!sourceUrl)
            throw new Error('Не задан URL внешней витрины');
        const source = parseExternalHttpUrl(sourceUrl);

        const requestPageHtml = async(pageUrl = '') => {
            const response = await axios.get(pageUrl, {
                responseType: 'text',
                timeout: 20000,
                maxContentLength: 10 * 1024 * 1024,
                maxRedirects: 4,
                beforeRedirect: ({href}) => {
                    if (parseExternalHttpUrl(href).origin !== source.origin)
                        throw new Error('Переадресация внешней витрины на другой сайт запрещена');
                },
                headers: {
                    'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36',
                    'Accept-Language': 'ru-RU,ru;q=0.9,en;q=0.7',
                },
            });

            return String(response.data || '');
        };

        const requestedItems = Math.max(1, parseInt(limit, 10) || 8);
        const parserLimit = Math.max(requestedItems + 24, requestedItems);
        const host = source.hostname;

        const parseItemsFromHtml = (html = '', pageUrl = sourceUrl) => {
            const parserChain = [
                () => this.parseExternalFeedItemsFromNextData(html, pageUrl, parserLimit),
            ];

            if (host.includes('litres.ru'))
                parserChain.push(() => this.parseLitresFeedItemsFromHtml(html, pageUrl, parserLimit));
            if (host.includes('mann-ivanov-ferber.ru'))
                parserChain.push(
                    () => this.parseMifFeedItemsFromHtml(html, pageUrl, parserLimit),
                    () => this.parseJsonLdProductFeedItems(html, pageUrl, parserLimit),
                );
            if (host.includes('alpinabook.ru'))
                parserChain.push(() => this.parseAlpinaFeedItemsFromHtml(html, pageUrl, parserLimit));

            parserChain.push(
                () => this.parseJsonLdProductFeedItems(html, pageUrl, parserLimit),
                () => this.parseMifFeedItemsFromHtml(html, pageUrl, parserLimit),
                () => this.parseLitresFeedItemsFromHtml(html, pageUrl, parserLimit),
                () => this.parseAlpinaFeedItemsFromHtml(html, pageUrl, parserLimit),
            );

            for (const parseItems of parserChain) {
                const items = dedupeExternalFeedItems(parseItems(), parserLimit);
                if (items.length)
                    return items;
            }

            return [];
        };

        let items = [];
        let hasMore = false;
        let genreOptions = [];

        const html = await requestPageHtml(sourceUrl);
        const parsedItems = parseItemsFromHtml(html, sourceUrl);
        const limited = limitExternalFeedItemsByBooks(parsedItems, requestedItems);
        items = limited.items;
        hasMore = limited.hasMore;
        genreOptions = buildExternalGenreOptions(parsedItems, sourceUrl);

        if (!items.length)
            throw new Error('Не удалось прочитать внешнюю витрину');

        return {sourceUrl, items, hasMore, genreOptions};
    }

    externalDiscoverySearchQueries(item = {}, limit = 32) {
        const title = String(item.title || '').trim();
        if (!title)
            return [];

        const baseQueries = [
            {title: `=${title}`, limit},
            {title: `*${title.substring(0, 80)}`, limit},
        ];
        const sources = getEnabledLibrarySources(this.config);
        if (sources.length <= 1)
            return baseQueries;

        return sources.flatMap((source) => baseQueries.map(query => Object.assign({}, query, {
            sourceId: source.id,
        })));
    }

    async findExternalDiscoveryCandidates(item = {}, limit = 32) {
        const found = [];
        const seen = new Set();
        for (const query of this.externalDiscoverySearchQueries(item, limit)) {
            const response = await this.dbSearcher.bookSearch(query);
            for (const book of (response.found || [])) {
                const key = String(book._uid || book.id || '').trim();
                if (key && seen.has(key))
                    continue;
                if (key)
                    seen.add(key);
                found.push(book);
            }

            await utils.processLoop();
        }

        return found;
    }

    buildLocalDiscoveryShelfV2(kind, books, {daysWindow = 0, popularityMap = {}} = {}) {
        let shelfConfig = null;
        if (kind === 'newest') {
            shelfConfig = {
                id: `newest-${daysWindow}d`,
                title: (daysWindow > 0 ? `Новинки за ${daysWindow} дней` : 'Последние поступления'),
                subtitle: (daysWindow > 0 ? `Книги, добавленные за последние ${daysWindow} дней` : 'Самые свежие книги по дате в библиотеке'),
                mode: 'newest',
            };
        } else if (kind === 'popular') {
            shelfConfig = {
                id: 'popular',
                title: 'Популярное в библиотеке',
                subtitle: 'Локальный рейтинг по чтению, спискам и оценкам',
                mode: 'popular',
            };
        }

        if (!shelfConfig)
            return null;

        const items = books.map((book) => this.decorateDiscoveryBook(book, {
            mode: shelfConfig.mode,
            popularityInfo: popularityMap[book._uid] || null,
        }));
        if (!items.length)
            return null;

        return {
            id: shelfConfig.id,
            title: shelfConfig.title,
            subtitle: shelfConfig.subtitle,
            source: 'local',
            sourceName: 'Локальная библиотека',
            updatedAt: Date.now(),
            items,
        };
    }

    pickDiscoveryBookMatchV2(item, books = []) {
        const title = normalizeDiscoveryText(item.title || '');
        if (!title)
            return null;

        const authorTokens = extractDiscoveryAuthorTokens(item.author || '');
        let best = null;
        let bestKind = '';
        let bestScore = -Infinity;

        for (const book of books) {
            const bookTitle = normalizeDiscoveryText(book.title || '');
            if (!bookTitle)
                continue;

            let score = -Infinity;
            if (bookTitle === title) {
                score = 1000;
            } else if (bookTitle.startsWith(title) || title.startsWith(bookTitle)) {
                score = 700;
            } else if (bookTitle.includes(title) || title.includes(bookTitle)) {
                score = 450;
            } else {
                continue;
            }

            const bookAuthor = normalizeDiscoveryText(book.author || '');
            let authorScore = 0;
            for (const token of authorTokens) {
                if (bookAuthor.includes(token))
                    authorScore += 90;
            }

            if (authorTokens.length && !authorScore)
                score -= 180;

            score += authorScore;
            if (!book.del)
                score += 15;
            if (String(book.ext || '').toLowerCase() === 'fb2')
                score += 12;
            score += parseInt(book.librate || '0', 10) || 0;

            const kind = (
                bookTitle === title && authorScore > 0 ? 'exact'
                    : (authorScore > 0 ? 'title-author'
                        : (bookTitle === title ? 'title' : 'title-partial'))
            );

            if (score > bestScore) {
                bestScore = score;
                best = book;
                bestKind = kind;
            }
        }

        return (bestScore >= 450 ? {book: best, kind: bestKind, score: bestScore} : null);
    }

    makeExternalDiscoveryPlaceholder(item = {}, index = 0) {
        const rawId = `${item.title || ''}|${item.author || ''}|${item.url || ''}|${index}`;
        const hash = crypto.createHash('md5').update(rawId, 'utf8').digest('hex');

        return {
            _uid: `external:${hash}`,
            id: `external-${hash.substring(0, 12)}`,
            title: String(item.title || '').trim(),
            author: String(item.author || '').trim(),
            series: '',
            serno: '',
            genre: '',
            ext: 'web',
            size: 0,
            date: '',
            librate: '',
            del: false,
            libid: '',
            file: '',
            discoveryUrl: String(item.url || '').trim(),
            discoveryCoverUrl: String(item.cover || '').trim(),
            discoveryRating: item.rating,
            discoveryMatchType: (item.kind === 'genre' ? 'genre' : 'missing-local'),
            discoveryMissingLocal: true,
            discoveryItemKind: String(item.kind || 'book').trim().toLowerCase() || 'book',
            discoveryFlags: {
                bestseller: !!item.isBestseller,
                isNew: !!item.isNew,
            },
        };
    }

    async matchExternalItemsToLocalBooksV2(items = [], limit = 8) {
        const result = [];
        const seenBookUids = new Set();
        const seenExternalItems = new Set();
        let matchedCount = 0;
        let missingCount = 0;

        for (let index = 0; index < items.length; index++) {
            const item = items[index];
            const externalKey = buildExternalFeedIdentity(item);
            if (externalKey && seenExternalItems.has(externalKey))
                continue;
            if (externalKey)
                seenExternalItems.add(externalKey);

            const candidates = await this.findExternalDiscoveryCandidates(item, 32);
            const match = this.pickDiscoveryBookMatchV2(item, candidates);

            if (match && match.book) {
                if (!seenBookUids.has(match.book._uid)) {
                    seenBookUids.add(match.book._uid);
                    result.push(Object.assign({}, match.book, {
                        discoveryUrl: item.url,
                        discoveryCoverUrl: item.cover,
                        discoveryRating: item.rating,
                        discoveryMatchType: match.kind,
                        discoveryItemKind: String(item.kind || 'book').trim().toLowerCase() || 'book',
                        discoveryFlags: {
                            bestseller: !!item.isBestseller,
                            isNew: !!item.isNew,
                        },
                    }));
                    matchedCount++;
                }
            } else {
                result.push(this.makeExternalDiscoveryPlaceholder(item, index));
                missingCount++;
            }

            if (result.length >= limit)
                break;

            await utils.processLoop();
        }

        return {
            items: result,
            matchedCount,
            missingCount,
        };
    }

    async fetchExternalDiscoveryItemsV2(discovery = {}) {
        try {
            const targetUrl = (discovery.externalBrowseUrl || discovery.externalUrl);
            return await this.fetchExternalFeedItems(discovery.externalLimit, targetUrl);
        } catch (e) {
            const details = String(e && e.message || '').trim();
            const suffix = details ? `: ${details}` : '';
            throw new Error(`Не удалось обновить внешний источник "${discovery.externalName || 'Внешний источник'}"${suffix}`);
        }
    }

    async buildExternalDiscoveryShelfV2(limit, discovery) {
        if (discovery.externalSource === 'none')
            return null;

        if (discovery.externalSource !== 'web-page')
            throw new Error(`Неизвестный источник витрины: ${discovery.externalSource}`);

        const feed = await this.fetchExternalDiscoveryItemsV2(discovery);
        const feedBooks = (Array.isArray(feed.items) ? feed.items : [])
            .filter(item => String(item && item.kind || 'book').trim().toLowerCase() !== 'genre');
        const matched = await this.matchExternalItemsToLocalBooksV2(feedBooks, limit);
        const items = matched.items
            .map((book) => this.decorateDiscoveryBook(book, {
                discoverySource: (discovery.externalName || 'Внешний источник'),
                matchKind: book.discoveryMatchType,
            }));
        const sourceName = (discovery.externalName || 'Внешний источник');
        const activeGenreName = String(discovery.externalBrowseName || '').trim();
        const genrePrefix = (activeGenreName ? `Жанр: ${activeGenreName} · ` : '');

        return {
            id: 'external-source',
            title: sourceName,
            subtitle: `${genrePrefix}В библиотеке ${matched.matchedCount} · вне библиотеки ${matched.missingCount}`,
            source: 'external',
            sourceName,
            sourceUrl: feed.sourceUrl,
            updatedAt: Date.now(),
            discoveryStale: false,
            discoveryHasMore: !!feed.hasMore,
            genreOptions: (feed.genreOptions || []),
            activeGenreUrl: (discovery.externalBrowseUrl || ''),
            activeGenreName,
            items,
            emptyMessage: 'Во внешнем источнике пока ничего не найдено.',
        };
    }
    async getDiscoveryShelvesV2(options = {}) {
        this.checkMyState();

        const discovery = await this.getDiscoveryConfigForRequest(options);
        if (!discovery.enabled)
            return {shelves: []};
        const db = this.db, generation = this.libraryAssetGeneration;

        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        const restriction = await this.resolveGenreFilter(options.userId, options.profileAccessToken);
        const filterShelfItems = (shelf) => {
            if (!shelf || !profileGenreFilter.isActive(restriction) || !Array.isArray(shelf.items))
                return shelf;
            return {
                ...shelf,
                items: shelf.items.filter(item => {
                    if (item && typeof item.genre === 'string')
                        return profileGenreFilter.allowsBook(restriction, item);
                    return restriction.mode !== 'allow';
                }),
            };
        };

        if (options.recommendationsOnly === true) {
            const user = await this.requireAuthorizedUser(options.userId, options.profileAccessToken);
            if (user.personalRecommendationsEnabled === false) return {shelves:[]};
            const limit = Math.max(1, Math.min(parseInt(options.personalLimit,10) || 12,24));
            const shelf = filterShelfItems(await this.buildSimilarBooksShelfV2(user,limit));
            this.checkLibraryAssetState(generation, db);
            return {shelves:shelf?.items?.length ? [shelf] : []};
        }

        const newestLimit = Math.max(1, Math.min(parseInt(options.newestLimit, 10) || discovery.shelfLimit, 24));
        const popularLimit = Math.max(1, Math.min(parseInt(options.popularLimit, 10) || discovery.shelfLimit, 24));
        const personalShelfLimit = Math.max(1, Math.min(parseInt(options.personalLimit, 10) || discovery.shelfLimit, 24));
        const personalSimilarLimit = Math.max(personalShelfLimit, Math.min(parseInt(options.personalSimilarLimit, 10) || Math.max(personalShelfLimit, 16), 96));

        const dbConfig = await this.dbConfig();
        const inpxHash = String(dbConfig.inpxHash || '').trim();
        if (options.externalOnly === true) {
            if (restriction.mode === 'allow' && profileGenreFilter.isActive(restriction))
                return {shelves: []};
            const shelf = filterShelfItems(await this.getExternalDiscoveryShelf(inpxHash, discovery, options));
            this.checkLibraryAssetState(generation, db);
            return {shelves: shelf ? [shelf] : []};
        }

        const {newestShelves:shelves, popularShelf} = await this.rememberDiscovery(
            `discovery:${inpxHash}:local:v2:${newestLimit}:${popularLimit}`,
            async() => {
                const popularityMap = await this.buildDiscoveryPopularityMap();
                const windows = await this.selectDiscoveryBookWindows(
                    'newest', newestLimit, discoveryNewestWindows, popularityMap, popularLimit,
                );
                const popular = windows.pop();
                const newestShelves = windows.map((books, index) => this.buildLocalDiscoveryShelfV2(
                    'newest', books, {daysWindow: discoveryNewestWindows[index]},
                )).filter(Boolean);
                return {newestShelves, popularShelf:this.buildLocalDiscoveryShelfV2('popular', popular, {popularityMap})};
            },
        );

        if (!shelves.length) {
            shelves.push({
                id: 'newest-0d',
                title: 'Новинки не найдены',
                subtitle: 'В индексе нет книг с датой поступления за последний год',
                mode: 'newest',
                source: 'local',
                sourceName: 'Локальная библиотека',
                updatedAt: Date.now(),
                items: [],
                emptyMessage: 'Нет книг с датой поступления за последний год. Обновите индекс или используйте раздел «Книги».',
            });
        }

        if (popularShelf)
            shelves.push(popularShelf);

        for (const shelf of await this.getPersonalDiscoveryShelvesV2(options.userId, options.profileAccessToken, personalShelfLimit, Object.assign({}, options, {personalSimilarLimit}))) {
            if (shelf)
                shelves.push(shelf);
        }

        if (options.includeExternal !== false && !(restriction.mode === 'allow' && profileGenreFilter.isActive(restriction))) {
            const shelf = await this.getExternalDiscoveryShelf(inpxHash, discovery, options);
            if (shelf) shelves.push(shelf);
        }

        this.checkLibraryAssetState(generation, db);
        return {shelves: profileGenreFilter.isActive(restriction) ? shelves.map(filterShelfItems) : shelves};
    }

    async getExternalDiscoveryShelf(inpxHash, discovery, options) {
        if (discovery.externalSource === 'none') return null;
        const limit = Math.max(1, Math.min(parseInt(options.externalLimit, 10) || discovery.shelfLimit, 120));
        const {externalSource, externalName, externalLimit, externalUrl, externalBrowseUrl, externalBrowseName, externalTtlMinutes} = discovery;
        try {
            return await this.rememberPersistedDiscovery(
                `discovery:${inpxHash}:external:${externalDiscoveryCacheVersion}:${externalSource}:${externalName}:${externalLimit}:${limit}:${externalUrl}:${externalBrowseUrl}:${externalBrowseName}:${externalTtlMinutes}`,
                () => this.buildExternalDiscoveryShelfV2(limit, discovery),
                externalTtlMinutes * 60 * 1000,
                {forceRefresh: options.forceRefresh === true},
            );
        } catch (e) {
            return {
                id: 'external-error',
                title: externalName || 'Внешний источник',
                subtitle: 'Внешний источник временно недоступен',
                source: 'external',
                sourceName: externalName || 'Внешний источник',
                sourceUrl: externalUrl || '',
                items: [],
                emptyMessage: e.message,
            };
        }
    }

    formatPersonalDiscoveryDate(value = '') {
        const time = Date.parse(String(value || ''));
        if (!Number.isFinite(time))
            return '';

        return new Date(time).toLocaleString('ru-RU', {
            day: '2-digit',
            month: '2-digit',
            hour: '2-digit',
            minute: '2-digit',
        });
    }


    getHiddenDiscoveryBooks(user = null) {
        const hiddenBooks = (((user || {}).discoveryPreferences || {}).hiddenBooks || []);
        return new Set(
            (Array.isArray(hiddenBooks) ? hiddenBooks : [])
                .map((bookUid) => String(bookUid || '').trim())
                .filter(Boolean)
        );
    }

    getPersonalReadBookSet(user = null, lists = []) {
        const readBookUids = new Set();
        const progressMap = (user && user.readerProgress && typeof(user.readerProgress) === 'object'
            ? user.readerProgress
            : {});

        for (const [bookUid, progress] of Object.entries(progressMap)) {
            if (Number(visibleProgress(progress)?.percent) >= READ_PERCENT)
                readBookUids.add(String(bookUid || '').trim());
        }

        for (const list of (Array.isArray(lists) ? lists : [])) {
            const entries = this.readingListStore.normalizeEntries(list.books);
            for (const entry of entries) {
                if (entry.read && !progressMap[entry.bookUid])
                    readBookUids.add(String(entry.bookUid || '').trim());
            }
        }

        return readBookUids;
    }

    async buildContinueReadingShelfV2(user = null, limit = 8, context = null) {
        const hiddenBookUids = this.getHiddenDiscoveryBooks(user);
        const progressMap = (context && context.progressMap
            ? context.progressMap
            : (user && user.readerProgress && typeof(user.readerProgress) === 'object' ? user.readerProgress : {}));
        const readBookUids = (context && context.readBookUids ? context.readBookUids : this.getPersonalReadBookSet(user, []));

        const rows = Object.entries(progressMap)
            .map(([bookUid, progress]) => ({
                bookUid: String(bookUid || '').trim(),
                progress: Object.assign({percent: 0, sectionId: '', updatedAt: ''}, progress || {}),
            }))
            .filter(item => item.bookUid && !hiddenBookUids.has(item.bookUid) && isReadingInProgress(item.progress))
            .sort((a, b) => String(b.progress.updatedAt || '').localeCompare(String(a.progress.updatedAt || '')));

        const items = [];
        let updatedAt = 0;

        for (const item of rows) {
            const book = await this.getBookRecordByUid(item.bookUid);
            if (!book)
                continue;

            const percent = progressPercent(item.progress.percent);
            const updatedLabel = this.formatPersonalDiscoveryDate(item.progress.updatedAt);
            items.push(Object.assign({}, book, {
                discoveryReason: `\u041f\u0440\u043e\u0433\u0440\u0435\u0441\u0441 ${percent}%${updatedLabel ? ` \u00b7 \u041e\u0442\u043a\u0440\u044b\u0432\u0430\u043b\u0438 ${updatedLabel}` : ''}`,
                discoveryRead: readBookUids.has(item.bookUid),
            }));

            updatedAt = Math.max(updatedAt, Date.parse(String(item.progress.updatedAt || '')) || 0);
            if (items.length >= limit)
                break;
        }

        return {
            id: 'continue-reading',
            title: '\u041f\u0440\u043e\u0434\u043e\u043b\u0436\u0438\u0442\u044c \u0447\u0442\u0435\u043d\u0438\u0435',
            subtitle: '\u041a\u043d\u0438\u0433\u0438, \u043a\u043e\u0442\u043e\u0440\u044b\u0435 \u0432\u044b \u043e\u0442\u043a\u0440\u044b\u0432\u0430\u043b\u0438 \u043d\u0435\u0434\u0430\u0432\u043d\u043e',
            source: 'personal',
            sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
            updatedAt: updatedAt || Date.now(),
            items,
            emptyMessage: '\u0417\u0434\u0435\u0441\u044c \u043f\u043e\u044f\u0432\u044f\u0442\u0441\u044f \u043a\u043d\u0438\u0433\u0438, \u043a\u043e\u0442\u043e\u0440\u044b\u0435 \u0432\u044b \u043d\u0430\u0447\u0430\u043b\u0438 \u0447\u0438\u0442\u0430\u0442\u044c.',
        };
    }

    async buildFromReadingListsShelfV2(user = null, limit = 8, context = null) {
        const hiddenBookUids = this.getHiddenDiscoveryBooks(user);
        if (!user || !user.id) {
            return {
                id: 'from-your-lists',
                title: '\u0418\u0437 \u0432\u0430\u0448\u0438\u0445 \u0441\u043f\u0438\u0441\u043a\u043e\u0432',
                subtitle: '\u041d\u0435\u043f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043d\u044b\u0435 \u043a\u043d\u0438\u0433\u0438 \u0438\u0437 \u0432\u0430\u0448\u0438\u0445 \u0441\u043f\u0438\u0441\u043a\u043e\u0432 \u0447\u0442\u0435\u043d\u0438\u044f',
                source: 'personal',
                sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
                updatedAt: Date.now(),
                items: [],
                emptyMessage: '\u0421\u043d\u0430\u0447\u0430\u043b\u0430 \u0432\u044b\u0431\u0435\u0440\u0438\u0442\u0435 \u043f\u0440\u043e\u0444\u0438\u043b\u044c \u0447\u0442\u0435\u043d\u0438\u044f.',
            };
        }

        const lists = (context && Array.isArray(context.lists) ? context.lists : await this.readingListStore.getLists(user.id, {}));
        const readBookUids = (context && context.readBookUids ? context.readBookUids : this.getPersonalReadBookSet(user, lists));
        const candidates = [];
        let updatedAt = 0;

        for (const list of lists) {
            const entries = this.readingListStore.normalizeEntries(list.books);
            const listUpdatedAt = Date.parse(String(list.updatedAt || list.createdAt || '')) || 0;
            updatedAt = Math.max(updatedAt, listUpdatedAt);

            entries.forEach((entry, index) => {
                candidates.push({
                    bookUid: entry.bookUid,
                    read: !!entry.read,
                    updatedAt: String(list.updatedAt || list.createdAt || ''),
                    order: index,
                });
            });
        }

        candidates.sort((a, b) => {
            if (a.read != b.read)
                return (a.read ? 1 : -1);

            const updatedCmp = String(b.updatedAt || '').localeCompare(String(a.updatedAt || ''));
            if (updatedCmp)
                return updatedCmp;

            return a.order - b.order;
        });

        const items = [];
        const seenBookUids = new Set();

        for (const item of candidates) {
            if (!item.bookUid || hiddenBookUids.has(item.bookUid) || seenBookUids.has(item.bookUid))
                continue;

            const book = await this.getBookRecordByUid(item.bookUid);
            if (!book)
                continue;

            seenBookUids.add(item.bookUid);
            items.push(Object.assign({}, book, {
                discoveryReason: '\u041d\u0430 \u043e\u0441\u043d\u043e\u0432\u0435 \u0432\u0430\u0448\u0435\u0439 \u0431\u0438\u0431\u043b\u0438\u043e\u0442\u0435\u043a\u0438',
                discoveryRead: (item.read || readBookUids.has(item.bookUid)),
            }));

            if (items.length >= limit)
                break;
        }

        return {
            id: 'from-your-lists',
            title: '\u0418\u0437 \u0432\u0430\u0448\u0438\u0445 \u0441\u043f\u0438\u0441\u043a\u043e\u0432',
            subtitle: '\u041a\u043d\u0438\u0433\u0438 \u0438\u0437 \u0432\u0430\u0448\u0438\u0445 \u043b\u0438\u0447\u043d\u044b\u0445 \u0441\u043f\u0438\u0441\u043a\u043e\u0432 \u0447\u0442\u0435\u043d\u0438\u044f',
            source: 'personal',
            sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
            updatedAt: updatedAt || Date.now(),
            items,
            emptyMessage: '\u0414\u043e\u0431\u0430\u0432\u044c\u0442\u0435 \u043a\u043d\u0438\u0433\u0438 \u0432 \u043b\u0438\u0447\u043d\u044b\u0435 \u0441\u043f\u0438\u0441\u043a\u0438, \u0438 \u043e\u043d\u0438 \u043f\u043e\u044f\u0432\u044f\u0442\u0441\u044f \u0437\u0434\u0435\u0441\u044c.',
        };
    }

    async buildUnfinishedSeriesShelfV2(user = null, limit = 8, context = null) {
        const hiddenBookUids = this.getHiddenDiscoveryBooks(user);
        if (!user || !user.id) {
            return {
                id: 'unfinished-series',
                title: '\u041d\u0435\u0437\u0430\u043a\u043e\u043d\u0447\u0435\u043d\u043d\u044b\u0435 \u0441\u0435\u0440\u0438\u0438',
                subtitle: '\u0421\u043b\u0435\u0434\u0443\u044e\u0449\u0438\u0435 \u043a\u043d\u0438\u0433\u0438 \u0432 \u0441\u0435\u0440\u0438\u044f\u0445, \u043a\u043e\u0442\u043e\u0440\u044b\u0435 \u0432\u044b \u0443\u0436\u0435 \u043d\u0430\u0447\u0430\u043b\u0438',
                source: 'personal',
                sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
                updatedAt: Date.now(),
                items: [],
                emptyMessage: '\u0421\u043d\u0430\u0447\u0430\u043b\u0430 \u0432\u044b\u0431\u0435\u0440\u0438\u0442\u0435 \u043f\u0440\u043e\u0444\u0438\u043b\u044c \u0447\u0442\u0435\u043d\u0438\u044f.',
            };
        }

        const progressMap = (context && context.progressMap
            ? context.progressMap
            : (user.readerProgress && typeof(user.readerProgress) === 'object' ? user.readerProgress : {}));
        const lists = (context && Array.isArray(context.lists) ? context.lists : await this.readingListStore.getLists(user.id, {}));
        const readBookUids = context?.readBookUids || this.getPersonalReadBookSet(user, lists);
        const restriction = require('../../shared/ProfileGenreFilter').normalizeFilter(user.genreFilter, {isAdmin: !!user.isAdmin});
        const seriesState = new Map();

        for (const [bookUid, progress] of Object.entries(progressMap)) {
            if (!(Number(visibleProgress(progress)?.percent) > 0)) continue;
            const book = await this.getBookRecordByUid(bookUid);
            if (!book || !book.series || !book.serno)
                continue;

            const key = String(book.series || '').trim().toLowerCase();
            const current = seriesState.get(key) || {
                series: book.series,
                maxSerno: 0,
                updatedAt: '',
                lastTitle: '',
            };

            if (Number(book.serno || 0) >= current.maxSerno) {
                current.maxSerno = Number(book.serno || 0);
                current.updatedAt = String(progress && progress.updatedAt || current.updatedAt || '');
                current.lastTitle = String(book.title || current.lastTitle || '');
            }

            seriesState.set(key, current);
        }

        for (const list of lists) {
            const entries = this.readingListStore.normalizeEntries(list.books);
            for (const entry of entries) {
                if (!readBookUids.has(entry.bookUid))
                    continue;

                const book = await this.getBookRecordByUid(entry.bookUid);
                if (!book || !book.series || !book.serno)
                    continue;

                const key = String(book.series || '').trim().toLowerCase();
                const current = seriesState.get(key) || {
                    series: book.series,
                    maxSerno: 0,
                    updatedAt: '',
                    lastTitle: '',
                };

                if (Number(book.serno || 0) >= current.maxSerno) {
                    current.maxSerno = Number(book.serno || 0);
                    current.updatedAt = String(list.updatedAt || list.createdAt || current.updatedAt || '');
                    current.lastTitle = String(book.title || current.lastTitle || '');
                }

                seriesState.set(key, current);
            }
        }

        const candidates = Array.from(seriesState.values())
            .sort((a, b) => String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')));

        const items = [];
        const seenBookUids = new Set();
        let updatedAt = 0;

        for (const state of candidates) {
            const response = await this.getSeriesBookList(state.series, {del:'0'}, restriction);
            const books = Array.isArray(response && response.books) ? response.books : [];
            const nextBook = books
                .filter((book) => book && book.series && Number(book.serno || 0) > Number(state.maxSerno || 0))
                .sort((a, b) => {
                    const sernoCmp = Number(a.serno || 0) - Number(b.serno || 0);
                    if (sernoCmp)
                        return sernoCmp;
                    return String(a.title || '').localeCompare(String(b.title || ''), 'ru');
                })
                .find((book) => book && book._uid && !hiddenBookUids.has(book._uid) && !readBookUids.has(book._uid) && !seenBookUids.has(book._uid));

            if (!nextBook)
                continue;

            seenBookUids.add(nextBook._uid);
            const seriesTotal = books.length;
            const seriesRead = books.filter((book) => book && book._uid && readBookUids.has(book._uid)).length;
            const updatedLabel = this.formatPersonalDiscoveryDate(state.updatedAt);
            const progressPrefix = seriesTotal > 0 ? `\u041f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043e ${seriesRead} \u0438\u0437 ${seriesTotal} \u00b7 ` : '';
            items.push(Object.assign({}, nextBook, {
                seriesRead,
                seriesTotal,
                discoveryReason: `${progressPrefix}\u0441\u043b\u0435\u0434\u0443\u044e\u0449\u0438\u0439 \u043f\u043e\u0441\u043b\u0435 \u00ab${state.lastTitle || '\u043f\u0440\u0435\u0434\u044b\u0434\u0443\u0449\u0435\u0439 \u043a\u043d\u0438\u0433\u0438'}\u00bb${updatedLabel ? ` \u00b7 \u0421\u0435\u0440\u0438\u044f \u043e\u0431\u043d\u043e\u0432\u043b\u0435\u043d\u0430 ${updatedLabel}` : ''}`,
                discoveryRead: false,
            }));

            updatedAt = Math.max(updatedAt, Date.parse(String(state.updatedAt || '')) || 0);
            if (items.length >= limit)
                break;
        }

        return {
            id: 'unfinished-series',
            title: '\u041d\u0435\u0437\u0430\u043a\u043e\u043d\u0447\u0435\u043d\u043d\u044b\u0435 \u0441\u0435\u0440\u0438\u0438',
            subtitle: '\u0421\u043b\u0435\u0434\u0443\u044e\u0449\u0438\u0435 \u043a\u043d\u0438\u0433\u0438 \u0432 \u0441\u0435\u0440\u0438\u044f\u0445, \u043a\u043e\u0442\u043e\u0440\u044b\u0435 \u0432\u044b \u0443\u0436\u0435 \u043d\u0430\u0447\u0430\u043b\u0438',
            source: 'personal',
            sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
            updatedAt: updatedAt || Date.now(),
            items,
            emptyMessage: '\u041a\u0430\u043a \u0442\u043e\u043b\u044c\u043a\u043e \u0432\u044b \u043d\u0430\u0447\u043d\u0451\u0442\u0435 \u0441\u0435\u0440\u0438\u044e, \u0437\u0434\u0435\u0441\u044c \u043f\u043e\u044f\u0432\u0438\u0442\u0441\u044f \u0441\u043b\u0435\u0434\u0443\u044e\u0449\u0438\u0439 \u0442\u043e\u043c.',
        };
    }

    getPersonalDiscoveryFeatureKeys(value = '', separator = ',') {
        const expression = (separator === 'keywords' ? /[,;|]/ : /,/);
        return Array.from(new Set(
            String(value || '')
                .split(expression)
                .map(item => item.trim().toLowerCase())
                .filter(item => item.length >= (separator === 'keywords' ? 3 : 1))
        ));
    }

    getPersonalDiscoveryProgressWeight(percentValue = 0) {
        const percent = Math.max(0, Math.min(1, Number(percentValue) || 0));
        if (percent < 0.03)
            return 0;
        if (percent < 0.1)
            return 0.25;
        if (percent < 0.5)
            return 1;
        if (percent < 0.95)
            return 2;
        return 3.5;
    }

    async buildPersonalDiscoveryTasteProfile(user = null, context = null) {
        const hiddenBookUids = this.getHiddenDiscoveryBooks(user);
        const progressMap = (context && context.progressMap
            ? context.progressMap
            : (user && user.readerProgress && typeof(user.readerProgress) === 'object' ? user.readerProgress : {}));
        const lists = (context && Array.isArray(context.lists)
            ? context.lists
            : (user && user.id ? await this.readingListStore.getLists(user.id, {}) : []));
        const discoveryPreferences = (user && user.discoveryPreferences && typeof(user.discoveryPreferences) === 'object'
            ? user.discoveryPreferences
            : {});
        const feedback = (discoveryPreferences.feedback && typeof(discoveryPreferences.feedback) === 'object'
            ? discoveryPreferences.feedback
            : {});
        const ignoredTasteBookUids = new Set(
            Object.entries(feedback)
                .filter(([, item]) => String(item && item.kind || '').trim().toLowerCase() === 'ignore_for_taste')
                .map(([bookUid]) => String(bookUid || '').trim())
                .filter(Boolean)
        );
        const discoveryEvents = (discoveryPreferences.events && typeof(discoveryPreferences.events) === 'object'
            ? discoveryPreferences.events
            : {});
        const tasteValue = (discoveryPreferences.taste && typeof(discoveryPreferences.taste) === 'object'
            ? discoveryPreferences.taste
            : {});
        const normalizeTasteList = (items, maxItems = 20) => Array.from(new Set(
            (Array.isArray(items) ? items : [])
                .map(item => String(item || '').replace(/\s+/g, ' ').trim())
                .filter(Boolean)
        )).slice(0, maxItems);
        const taste = {
            genres: normalizeTasteList(tasteValue.genres).map(item => item.toLowerCase()),
            authors: normalizeTasteList(tasteValue.authors),
            languages: normalizeTasteList(tasteValue.languages, 10).map(item => item.toLowerCase()),
            explorationRatio: Math.max(0.1, Math.min(0.3, Number(tasteValue.explorationRatio) || 0.15)),
            completedAt: String(tasteValue.completedAt || '').trim(),
            promptDismissedAt: String(tasteValue.promptDismissedAt || '').trim(),
            updatedAt: String(tasteValue.updatedAt || '').trim(),
        };
        const profile = {
            authorWeights: new Map(),
            seriesWeights: new Map(),
            genreWeights: new Map(),
            keywordWeights: new Map(),
            languageWeights: new Map(),
            rejectedAuthorWeights: new Map(),
            rejectedSeriesWeights: new Map(),
            rejectedGenreWeights: new Map(),
            rejectedKeywordWeights: new Map(),
            discoveryEvents,
            taste,
            explicitTasteAuthors: new Set(taste.authors.map(item => String(item || '').trim().toLowerCase()).filter(Boolean)),
            explicitTasteGenres: new Set(taste.genres),
            explicitTasteLanguages: new Set(taste.languages),
            knownBookUids: new Set(hiddenBookUids),
            signalCount: 0,
            updatedAt: 0,
        };
        const signals = new Map();
        const bookCache = new Map();
        const loadBook = async(bookUid = '') => {
            const normalizedBookUid = String(bookUid || '').trim();
            if (!normalizedBookUid)
                return null;
            if (!bookCache.has(normalizedBookUid))
                bookCache.set(normalizedBookUid, await this.getBookRecordByUid(normalizedBookUid));
            return bookCache.get(normalizedBookUid);
        };
        const addWeight = (map, key, amount) => {
            const normalizedKey = String(key || '').trim().toLowerCase();
            if (!normalizedKey || !Number(amount))
                return;
            map.set(normalizedKey, (map.get(normalizedKey) || 0) + Number(amount));
        };
        const rememberSignal = (bookUid = '', amount = 0, stamp = '') => {
            const normalizedBookUid = String(bookUid || '').trim();
            if (!normalizedBookUid)
                return;
            profile.knownBookUids.add(normalizedBookUid);
            if (!Number(amount) || hiddenBookUids.has(normalizedBookUid) || ignoredTasteBookUids.has(normalizedBookUid))
                return;

            const current = signals.get(normalizedBookUid) || {amount: 0, stamp: ''};
            current.amount = Math.min(4.5, current.amount + Number(amount));
            if (String(stamp || '').localeCompare(String(current.stamp || '')) > 0)
                current.stamp = String(stamp || '');
            signals.set(normalizedBookUid, current);
        };
        const getRecencyMultiplier = (stamp = '') => {
            const time = Date.parse(String(stamp || '')) || 0;
            if (!time)
                return 1;
            const ageDays = Math.max(0, Math.floor((Date.now() - time) / 86400000));
            if (ageDays <= 7)
                return 1.45;
            if (ageDays <= 30)
                return 1.25;
            if (ageDays <= 90)
                return 1.1;
            return 1;
        };
        const applyPositiveBook = (book, signal = {}) => {
            if (!book)
                return;
            const weightedAmount = Number(signal.amount || 0) * getRecencyMultiplier(signal.stamp);
            addWeight(profile.authorWeights, book.author, 2.2 * weightedAmount);
            addWeight(profile.seriesWeights, book.series, 1.2 * weightedAmount);
            this.getPersonalDiscoveryFeatureKeys(book.genre)
                .forEach(genre => addWeight(profile.genreWeights, genre, 1.8 * weightedAmount));
            this.getPersonalDiscoveryFeatureKeys(book.keywords, 'keywords')
                .forEach(keyword => addWeight(profile.keywordWeights, keyword, 1.4 * weightedAmount));
            addWeight(profile.languageWeights, book.lang, 0.25 * weightedAmount);
            profile.updatedAt = Math.max(profile.updatedAt, Date.parse(String(signal.stamp || '')) || 0);
        };
        const applyRejectedBook = (book, kind = 'not_interested') => {
            if (!book)
                return;
            if (kind === 'already_read' || kind === 'more_like_this' || kind === 'ignore_for_taste')
                return;

            const authorAmount = (kind === 'dislike_author' ? 4 : (kind === 'dislike_genre' ? 0.15 : 1.5));
            const seriesAmount = (kind === 'dislike_author' ? 1 : (kind === 'dislike_genre' ? 0.15 : 1));
            const genreAmount = (kind === 'dislike_genre' ? 3 : (kind === 'dislike_author' ? 0.25 : 1));
            const keywordAmount = (kind === 'dislike_genre' ? 1 : (kind === 'dislike_author' ? 0.15 : 0.7));
            addWeight(profile.rejectedAuthorWeights, book.author, authorAmount);
            addWeight(profile.rejectedSeriesWeights, book.series, seriesAmount);
            this.getPersonalDiscoveryFeatureKeys(book.genre)
                .forEach(genre => addWeight(profile.rejectedGenreWeights, genre, genreAmount));
            this.getPersonalDiscoveryFeatureKeys(book.keywords, 'keywords')
                .forEach(keyword => addWeight(profile.rejectedKeywordWeights, keyword, keywordAmount));
        };

        for (const [bookUid, progress] of Object.entries(progressMap)) {
            const normalizedBookUid = String(bookUid || '').trim();
            profile.knownBookUids.add(normalizedBookUid);
            if (!progress || progress.hidden === true)
                continue;
            rememberSignal(
                normalizedBookUid,
                this.getPersonalDiscoveryProgressWeight(progress.percent),
                progress.updatedAt,
            );
        }

        for (const list of lists) {
            for (const entry of this.readingListStore.normalizeEntries(list.books)) {
                rememberSignal(
                    entry.bookUid,
                    (entry.read ? 2.5 : 0.8),
                    list.updatedAt || list.createdAt,
                );
            }
        }

        for (const [bookUid, item] of Object.entries(feedback)) {
            const kind = String(item && item.kind || '').trim().toLowerCase();
            profile.knownBookUids.add(String(bookUid || '').trim());
            if (kind === 'more_like_this')
                rememberSignal(bookUid, 4, item && item.updatedAt);
        }

        for (const [bookUid, item] of Object.entries(discoveryEvents)) {
            if ((Number(item && item.startCount) || 0) > 0)
                profile.knownBookUids.add(String(bookUid || '').trim());
        }

        for (const [bookUid, signal] of signals)
            applyPositiveBook(await loadBook(bookUid), signal);
        profile.signalCount = signals.size;

        taste.authors.forEach(author => addWeight(profile.authorWeights, author, 5));
        taste.genres.forEach(genre => addWeight(profile.genreWeights, genre, 4));
        taste.languages.forEach(language => addWeight(profile.languageWeights, language, 2));
        profile.updatedAt = Math.max(profile.updatedAt, Date.parse(String(taste.updatedAt || taste.completedAt || '')) || 0);

        // A long-lived profile may contain thousands of dismissed books. Recent
        // feedback is enough to adjust taste without turning a shelf request into
        // thousands of random reads from the book index.
        const feedbackEntries = Object.entries(feedback).slice(-200);
        const feedbackBookUids = new Set(feedbackEntries.map(([bookUid]) => bookUid));
        for (const [bookUid, item] of feedbackEntries)
            applyRejectedBook(await loadBook(bookUid), String(item && item.kind || 'not_interested'));
        for (const bookUid of Array.from(hiddenBookUids).filter(item => !feedbackBookUids.has(item)).slice(-200))
            applyRejectedBook(await loadBook(bookUid), 'not_interested');

        return profile;
    }

    scorePersonalDiscoveryCandidate(book = {}, profile = {}, rotationSeed = 0) {
        const getWeight = (map, key) => {
            const normalizedKey = String(key || '').trim().toLowerCase();
            if (!normalizedKey)
                return 0;
            return Number(map instanceof Map ? map.get(normalizedKey) : (map || {})[normalizedKey]) || 0;
        };
        const authorKey = String(book.author || '').trim().toLowerCase();
        const seriesKey = String(book.series || '').trim().toLowerCase();
        const genreKeys = this.getPersonalDiscoveryFeatureKeys(book.genre);
        const keywordKeys = this.getPersonalDiscoveryFeatureKeys(book.keywords, 'keywords');
        const languageKey = String(book.lang || '').trim().toLowerCase();
        const bookUid = String(book._uid || book.bookUid || '').trim();
        let contentScore = 0;

        contentScore += getWeight(profile.authorWeights, authorKey) * 32;
        contentScore += getWeight(profile.seriesWeights, seriesKey) * 36;
        genreKeys.forEach(key => contentScore += getWeight(profile.genreWeights, key) * 26);
        keywordKeys.forEach(key => contentScore += getWeight(profile.keywordWeights, key) * 20);
        if (contentScore <= 0)
            return 0;

        let score = contentScore;
        score += Math.min(8, getWeight(profile.languageWeights, languageKey) * 2);
        score -= getWeight(profile.rejectedAuthorWeights, authorKey) * 28;
        score -= getWeight(profile.rejectedSeriesWeights, seriesKey) * 24;
        genreKeys.forEach(key => score -= getWeight(profile.rejectedGenreWeights, key) * 18);
        keywordKeys.forEach(key => score -= getWeight(profile.rejectedKeywordWeights, key) * 12);
        if (score <= 0)
            return 0;

        const discoveryEvent = ((profile.discoveryEvents || {})[bookUid] || {});
        const impressionCount = Math.max(0, Number(discoveryEvent.impressionCount) || 0);
        const openCount = Math.max(0, Number(discoveryEvent.openCount) || 0);
        const lastShownTime = Date.parse(String(discoveryEvent.lastShownAt || ''));
        const shownAgeDays = Number.isFinite(lastShownTime)
            ? Math.max(0, Math.floor((Date.now() - lastShownTime) / 86400000))
            : Number.MAX_SAFE_INTEGER;
        if (impressionCount >= 3 && openCount === 0 && shownAgeDays < 30)
            return 0;

        const ignoredImpressions = Math.max(0, impressionCount - Math.max(1, openCount * 2));
        score -= Math.min(50, ignoredImpressions * 10);
        if (impressionCount > 0 && shownAgeDays < 7)
            score -= 8;
        score += Math.min(12, openCount * 4);
        if (score <= 0)
            return 0;

        score += Math.max(0, Math.min(5, Number(book.librate) || 0)) * 4;
        const bookTime = Date.parse(String(book.date || ''));
        if (Number.isFinite(bookTime)) {
            const ageDays = Math.max(0, Math.floor((Date.now() - bookTime) / 86400000));
            score += Math.max(0, 12 - (Math.min(ageDays, 365) * 12 / 365));
        }

        const numericSeed = Number(rotationSeed) || 0;
        const stableHash = String(book._uid || book.id || '')
            .split('')
            .reduce((sum, char) => ((sum * 33) + char.charCodeAt(0) + numericSeed) % 9973, numericSeed);
        score += (stableHash / 9973) * 8;
        return score;
    }

    scorePersonalDiscoveryExplorationCandidate(book = {}, profile = {}, rotationSeed = 0) {
        const getWeight = (map, key) => {
            const normalizedKey = String(key || '').trim().toLowerCase();
            return normalizedKey ? (Number(map instanceof Map ? map.get(normalizedKey) : (map || {})[normalizedKey]) || 0) : 0;
        };
        const authorKey = String(book.author || '').trim().toLowerCase();
        const seriesKey = String(book.series || '').trim().toLowerCase();
        const genreKeys = this.getPersonalDiscoveryFeatureKeys(book.genre);
        const keywordKeys = this.getPersonalDiscoveryFeatureKeys(book.keywords, 'keywords');
        const languageKey = String(book.lang || '').trim().toLowerCase();
        const bookUid = String(book._uid || book.bookUid || '').trim();

        if (getWeight(profile.rejectedAuthorWeights, authorKey) > 0 || getWeight(profile.rejectedSeriesWeights, seriesKey) > 0)
            return 0;
        if (genreKeys.some(key => getWeight(profile.rejectedGenreWeights, key) >= 1))
            return 0;
        if (keywordKeys.some(key => getWeight(profile.rejectedKeywordWeights, key) >= 1))
            return 0;

        const discoveryEvent = ((profile.discoveryEvents || {})[bookUid] || {});
        const impressionCount = Math.max(0, Number(discoveryEvent.impressionCount) || 0);
        const openCount = Math.max(0, Number(discoveryEvent.openCount) || 0);
        const lastShownTime = Date.parse(String(discoveryEvent.lastShownAt || ''));
        const shownAgeDays = Number.isFinite(lastShownTime)
            ? Math.max(0, Math.floor((Date.now() - lastShownTime) / 86400000))
            : Number.MAX_SAFE_INTEGER;
        if (impressionCount >= 3 && openCount === 0 && shownAgeDays < 30)
            return 0;

        let score = 22;
        score += Math.max(0, Math.min(5, Number(book.librate) || 0)) * 5;
        if (profile.explicitTasteLanguages instanceof Set && profile.explicitTasteLanguages.has(languageKey))
            score += 6;
        const bookTime = Date.parse(String(book.date || ''));
        if (Number.isFinite(bookTime)) {
            const ageDays = Math.max(0, Math.floor((Date.now() - bookTime) / 86400000));
            score += Math.max(0, 14 - (Math.min(ageDays, 730) * 14 / 730));
        }
        score -= Math.min(40, Math.max(0, impressionCount - Math.max(1, openCount * 2)) * 10);
        if (impressionCount > 0 && shownAgeDays < 7)
            score -= 8;
        score += Math.min(12, openCount * 4);

        const numericSeed = Number(rotationSeed) || 0;
        const stableHash = String(book._uid || book.id || '')
            .split('')
            .reduce((sum, char) => ((sum * 33) + char.charCodeAt(0) + numericSeed) % 9973, numericSeed);
        score += (stableHash / 9973) * 10;
        return Math.max(0, score);
    }

    getPersonalDiscoveryGenreReason(genres = [], profile = {}) {
        const matchedGenres = (Array.isArray(genres) ? genres : [])
            .map(genre => String(genre || '').trim())
            .filter(Boolean);
        if (!matchedGenres.length)
            return '';
        if (matchedGenres.some(isSensitiveDiscoveryGenre))
            return '\u0423\u0447\u0438\u0442\u044b\u0432\u0430\u0435\u0442 \u0432\u0430\u0448\u0438 \u0447\u0438\u0442\u0430\u0442\u0435\u043b\u044c\u0441\u043a\u0438\u0435 \u0438\u043d\u0442\u0435\u0440\u0435\u0441\u044b';

        const explicitGenres = (profile.explicitTasteGenres instanceof Set ? profile.explicitTasteGenres : new Set());
        return matchedGenres.some(genre => explicitGenres.has(genre.toLowerCase()))
            ? `\u0412\u044b \u0432\u044b\u0431\u0440\u0430\u043b\u0438 \u0436\u0430\u043d\u0440: ${matchedGenres.slice(0, 2).join(', ')}`
            : `\u041f\u043e\u0445\u043e\u0436\u0438\u0435 \u0436\u0430\u043d\u0440\u044b: ${matchedGenres.slice(0, 2).join(', ')}`;
    }

    async buildSimilarBooksShelfV2(user = null, limit = 8, context = null) {
        if (user?.personalRecommendationsEnabled === false)
            return {id:'similar-books',title:'Персональные рекомендации',source:'personal',items:[],
                emptyMessage:'Персональные рекомендации отключены в настройках профиля.'};
        if (!user || !user.id) {
            return {
                id: 'similar-books',
                title: '\u041f\u043e\u0445\u043e\u0436\u0435 \u043d\u0430 \u0442\u043e, \u0447\u0442\u043e \u0432\u044b \u0447\u0438\u0442\u0430\u043b\u0438',
                subtitle: '\u041a\u043d\u0438\u0433\u0438 \u0441 \u043f\u043e\u0445\u043e\u0436\u0438\u043c\u0438 \u0430\u0432\u0442\u043e\u0440\u0430\u043c\u0438, \u0441\u0435\u0440\u0438\u044f\u043c\u0438 \u0438 \u0436\u0430\u043d\u0440\u0430\u043c\u0438',
                source: 'personal',
                sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
                updatedAt: Date.now(),
                items: [],
                emptyMessage: '\u0421\u043d\u0430\u0447\u0430\u043b\u0430 \u0432\u044b\u0431\u0435\u0440\u0438\u0442\u0435 \u043f\u0440\u043e\u0444\u0438\u043b\u044c \u0447\u0442\u0435\u043d\u0438\u044f.',
            };
        }

        const lists = (context && Array.isArray(context.lists) ? context.lists : await this.readingListStore.getLists(user.id, {}));
        const readBookUids = (context && context.readBookUids ? context.readBookUids : this.getPersonalReadBookSet(user, lists));
        const profile = await this.buildPersonalDiscoveryTasteProfile(user, Object.assign({}, context || {}, {lists}));
        const preferredAuthors = Object.fromEntries(profile.authorWeights);
        const preferredSeries = Object.fromEntries(profile.seriesWeights);
        const preferredGenres = Object.fromEntries(profile.genreWeights);
        const preferredKeywords = Object.fromEntries(profile.keywordWeights);
        const preferredLanguages = Object.fromEntries(profile.languageWeights);
        const rejectedAuthors = Object.fromEntries(profile.rejectedAuthorWeights);
        const rejectedSeries = Object.fromEntries(profile.rejectedSeriesWeights);
        const rejectedGenres = Object.fromEntries(profile.rejectedGenreWeights);
        const rejectedKeywords = Object.fromEntries(profile.rejectedKeywordWeights);
        const displayLimit = Math.max(1, Math.min(parseInt(limit, 10) || 8, 96));
        const probeLimit = displayLimit + 1;
        if (!Object.keys(preferredAuthors).length && !Object.keys(preferredSeries).length && !Object.keys(preferredGenres).length && !Object.keys(preferredKeywords).length && !Object.keys(preferredLanguages).length) {
            return {
                id: 'similar-books',
                title: '\u041f\u043e\u0445\u043e\u0436\u0435 \u043d\u0430 \u0442\u043e, \u0447\u0442\u043e \u0432\u044b \u0447\u0438\u0442\u0430\u043b\u0438',
                subtitle: '\u041a\u043d\u0438\u0433\u0438 \u0441 \u043f\u043e\u0445\u043e\u0436\u0438\u043c\u0438 \u0430\u0432\u0442\u043e\u0440\u0430\u043c\u0438, \u0441\u0435\u0440\u0438\u044f\u043c\u0438 \u0438 \u0436\u0430\u043d\u0440\u0430\u043c\u0438',
                source: 'personal',
                sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
                updatedAt: Date.now(),
                discoveryTaste: profile.taste,
                discoveryNeedsTasteSetup: !profile.taste.completedAt && !profile.taste.promptDismissedAt,
                items: [],
                emptyMessage: '\u0412\u044b\u0431\u0435\u0440\u0438\u0442\u0435 \u043b\u044e\u0431\u0438\u043c\u044b\u0435 \u0436\u0430\u043d\u0440\u044b, \u0430\u0432\u0442\u043e\u0440\u043e\u0432 \u0438\u043b\u0438 \u044f\u0437\u044b\u043a\u0438 \u0432\u044b\u0448\u0435 \u2014 \u043b\u0438\u0431\u043e \u043d\u0430\u0447\u043d\u0438\u0442\u0435 \u0447\u0438\u0442\u0430\u0442\u044c.',
            };
        }

        const rotationSeed = String(user.id || '')
            .split('')
            .reduce((sum, char) => ((sum * 31) + char.charCodeAt(0)) % 9973, Math.floor(Date.now() / 86400000));

        const rows = await require('./CatalogueScan').scanBooks(this.db, scanLoop => `
                const knownBookUids = new Set(${this.db.esc(Array.from(profile.knownBookUids))});
                const preferredAuthors = ${this.db.esc(preferredAuthors)};
                const preferredSeries = ${this.db.esc(preferredSeries)};
                const preferredGenres = ${this.db.esc(preferredGenres)};
                const preferredKeywords = ${this.db.esc(preferredKeywords)};
                const preferredLanguages = ${this.db.esc(preferredLanguages)};
                const rejectedAuthors = ${this.db.esc(rejectedAuthors)};
                const rejectedSeries = ${this.db.esc(rejectedSeries)};
                const rejectedGenres = ${this.db.esc(rejectedGenres)};
                const rejectedKeywords = ${this.db.esc(rejectedKeywords)};
                const limit = ${this.db.esc(Math.max(probeLimit * 16 + 64, 192))};
                const rotationSeed = ${this.db.esc(rotationSeed)};

                const createTopRanked = ${require('./DiscoverySelection').createTopRanked.toString()};
                const compare = (a, b) => (b.score || 0) - (a.score || 0)
                    || String(a.row.title || '').localeCompare(String(b.row.title || ''), 'ru')
                    || a.order - b.order;
                const affinity = createTopRanked(limit, compare);
                const exploration = createTopRanked(limit, compare);
                let order = 0;
                let readCount = 0;
                const now = Date.now();
                ${scanLoop}
                    if (++readCount % 1024 === 0)
                        await new Promise(resolve => setImmediate(resolve));
                    if (!row || row.del || !row.title || !row._uid || knownBookUids.has(row._uid))
                        continue;

                    let score = 0;
                    const authorKey = String(row.author || '').trim().toLowerCase();
                    const seriesKey = String(row.series || '').trim().toLowerCase();
                    const genreKeys = String(row.genre || '').split(',').map(item => item.trim().toLowerCase()).filter(Boolean);
                    const keywordKeys = String(row.keywords || '').split(/[,;|]/).map(item => item.trim().toLowerCase()).filter(item => item.length >= 3);
                    const languageKey = String(row.lang || '').trim().toLowerCase();

                    if (authorKey && preferredAuthors[authorKey])
                        score += preferredAuthors[authorKey] * 32;
                    if (seriesKey && preferredSeries[seriesKey])
                        score += preferredSeries[seriesKey] * 36;
                    for (const genreKey of genreKeys) {
                        if (preferredGenres[genreKey])
                            score += preferredGenres[genreKey] * 26;
                    }
                    for (const keywordKey of keywordKeys) {
                        if (preferredKeywords[keywordKey])
                            score += preferredKeywords[keywordKey] * 20;
                    }

                    const discoveryExplore = !score;
                    if (discoveryExplore)
                        score = 22;

                    if (languageKey && preferredLanguages[languageKey])
                        score += Math.min(8, preferredLanguages[languageKey] * 2);
                    if (authorKey && rejectedAuthors[authorKey])
                        score -= rejectedAuthors[authorKey] * 28;
                    if (seriesKey && rejectedSeries[seriesKey])
                        score -= rejectedSeries[seriesKey] * 24;
                    for (const genreKey of genreKeys) {
                        if (rejectedGenres[genreKey])
                            score -= rejectedGenres[genreKey] * 18;
                    }
                    for (const keywordKey of keywordKeys) {
                        if (rejectedKeywords[keywordKey])
                            score -= rejectedKeywords[keywordKey] * 12;
                    }
                    if (score <= 0)
                        continue;

                    if (row.librate)
                        score += Math.max(0, Math.min(5, Number(row.librate) || 0)) * 4;
                    if (row.date) {
                        const bookTime = Date.parse(row.date);
                        if (Number.isFinite(bookTime)) {
                            const ageDays = Math.max(0, Math.floor((now - bookTime) / 86400000));
                            score += Math.max(0, 12 - (Math.min(ageDays, 365) * 12 / 365));
                        }
                    }

                    const uid = String(row._uid);
                    let stableHash = rotationSeed;
                    for (let i = 0; i < uid.length; i++)
                        stableHash = (stableHash * 33 + uid.charCodeAt(i) + rotationSeed) % 9973;
                    score += (stableHash / 9973) * 8;

                    const target = discoveryExplore ? exploration : affinity;
                    target.add({row, score, order: order++});
                }

                const ranked = (top, explore) => top.ranked().map(({row, score}) =>
                    ({...row, _similarityScore: score, _discoveryExplore: explore}));
                return ranked(affinity, false).concat(ranked(exploration, true));
            `);

        const rawItems = ((rows[0] && rows[0].rawResult) ? rows[0].rawResult : [])
            .map(book => Object.assign({}, book, {
                _similarityScore: (book._discoveryExplore
                    ? this.scorePersonalDiscoveryExplorationCandidate(book, profile, rotationSeed)
                    : this.scorePersonalDiscoveryCandidate(book, profile, rotationSeed)),
            }))
            .filter(book => book._similarityScore > 0);
        const items = [];
        const authorCounts = new Map();
        const seriesCounts = new Map();
        const genreCounts = new Map();
        const affinityRemaining = rawItems.filter(book => !book._discoveryExplore);
        const explorationRemaining = rawItems.filter(book => book._discoveryExplore);
        const explorationRatio = Math.max(0.1, Math.min(0.3, Number(profile.taste && profile.taste.explorationRatio) || 0.15));
        const desiredExplorationCount = Math.min(explorationRemaining.length, Math.max(1, Math.round(displayLimit * explorationRatio)));
        let explorationCount = 0;

        while ((affinityRemaining.length || explorationRemaining.length) && items.length < probeLimit) {
            const explorationDue = explorationCount < desiredExplorationCount
                && (items.length + 1) >= Math.ceil(((explorationCount + 1) * displayLimit) / desiredExplorationCount);
            let remaining = (explorationDue ? explorationRemaining : affinityRemaining);
            if (!remaining.length)
                remaining = (explorationDue ? affinityRemaining : explorationRemaining);
            let bestIndex = -1;
            let bestAdjustedScore = -Infinity;
            for (let index = 0; index < remaining.length; index++) {
                const candidate = remaining[index];
                const authorKey = String(candidate.author || '').trim().toLowerCase();
                const seriesKey = String(candidate.series || '').trim().toLowerCase();
                if (authorKey && (authorCounts.get(authorKey) || 0) >= 2)
                    continue;
                if (seriesKey && (seriesCounts.get(seriesKey) || 0) >= 1)
                    continue;

                const genrePenalty = this.getPersonalDiscoveryFeatureKeys(candidate.genre)
                    .reduce((sum, key) => sum + (genreCounts.get(key) || 0) * 10, 0);
                const adjustedScore = Number(candidate._similarityScore || 0)
                    - (authorKey ? (authorCounts.get(authorKey) || 0) * 35 : 0)
                    - (seriesKey ? (seriesCounts.get(seriesKey) || 0) * 60 : 0)
                    - genrePenalty;
                if (adjustedScore > bestAdjustedScore) {
                    bestAdjustedScore = adjustedScore;
                    bestIndex = index;
                }
            }
            if (bestIndex < 0)
                break;

            const [book] = remaining.splice(bestIndex, 1);
            const authorKey = String(book.author || '').trim().toLowerCase();
            const seriesKey = String(book.series || '').trim().toLowerCase();
            const reasons = [];
            if (book._discoveryExplore) {
                reasons.push('\u041d\u0435\u043c\u043d\u043e\u0433\u043e \u043d\u043e\u0432\u043e\u0433\u043e \u0434\u043b\u044f \u0440\u0430\u0437\u043d\u043e\u043e\u0431\u0440\u0430\u0437\u0438\u044f');
                if (Number(book.librate) >= 4)
                    reasons.push('\u0412\u044b\u0441\u043e\u043a\u0430\u044f \u043e\u0446\u0435\u043d\u043a\u0430');
                explorationCount++;
            } else if (authorKey && profile.authorWeights.has(authorKey)) {
                reasons.push(profile.explicitTasteAuthors.has(authorKey)
                    ? `\u0412\u044b \u0432\u044b\u0431\u0440\u0430\u043b\u0438 \u0430\u0432\u0442\u043e\u0440\u0430: ${book.author}`
                    : `\u041f\u043e\u0445\u043e\u0436\u0438\u0439 \u0430\u0432\u0442\u043e\u0440: ${book.author}`);
            }
            if (seriesKey && profile.seriesWeights.has(seriesKey))
                reasons.push(`\u0421\u0435\u0440\u0438\u044f: ${book.series}`);

            const matchedGenres = String(book.genre || '')
                .split(',')
                .map(item => item.trim())
                .filter(Boolean)
                .filter((genre) => profile.genreWeights.has(String(genre || '').trim().toLowerCase()));
            const genreReason = this.getPersonalDiscoveryGenreReason(matchedGenres, profile);
            if (genreReason)
                reasons.push(genreReason);

            const matchedKeywords = this.getPersonalDiscoveryFeatureKeys(book.keywords, 'keywords')
                .filter(keyword => profile.keywordWeights.has(keyword));
            if (matchedKeywords.length)
                reasons.push(`\u0422\u0435\u043c\u044b: ${matchedKeywords.slice(0, 2).join(', ')}`);

            items.push(Object.assign({}, book, {
                discoveryReason: (reasons.length ? reasons.join(' \u00b7 ') : '\u041f\u043e\u0445\u043e\u0436\u0435 \u043d\u0430 \u0442\u043e, \u0447\u0442\u043e \u0432\u044b \u0447\u0438\u0442\u0430\u043b\u0438'),
                discoveryExploration: book._discoveryExplore === true,
                discoveryRead: readBookUids.has(String(book._uid || '').trim()),
            }));

            if (authorKey)
                authorCounts.set(authorKey, (authorCounts.get(authorKey) || 0) + 1);
            if (seriesKey)
                seriesCounts.set(seriesKey, (seriesCounts.get(seriesKey) || 0) + 1);
            this.getPersonalDiscoveryFeatureKeys(book.genre)
                .forEach(key => genreCounts.set(key, (genreCounts.get(key) || 0) + 1));
        }

        const hasMore = items.length > displayLimit;
        const visibleItems = items.slice(0, displayLimit);

        return {
            id: 'similar-books',
            title: '\u041f\u043e\u0445\u043e\u0436\u0435 \u043d\u0430 \u0442\u043e, \u0447\u0442\u043e \u0432\u044b \u0447\u0438\u0442\u0430\u043b\u0438',
            subtitle: '\u041f\u043e\u0434\u0431\u043e\u0440\u043a\u0430 \u043f\u043e \u0430\u0432\u0442\u043e\u0440\u0430\u043c, \u0441\u0435\u0440\u0438\u044f\u043c, \u0436\u0430\u043d\u0440\u0430\u043c \u0438 \u0442\u0435\u043c\u0430\u043c \u0438\u0437 \u0432\u0430\u0448\u0435\u0439 \u0438\u0441\u0442\u043e\u0440\u0438\u0438',
            source: 'personal',
            sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
            updatedAt: profile.updatedAt || Date.now(),
            discoveryHasMore: hasMore,
            discoveryTaste: profile.taste,
            discoveryNeedsTasteSetup: !profile.taste.completedAt && !profile.taste.promptDismissedAt,
            discoveryExplorationRatio: explorationRatio,
            items: visibleItems,
            emptyMessage: '\u041f\u043e\u043a\u0430 \u043c\u0430\u043b\u043e \u0434\u0430\u043d\u043d\u044b\u0445 \u0434\u043b\u044f \u0440\u0435\u043a\u043e\u043c\u0435\u043d\u0434\u0430\u0446\u0438\u0439. \u041f\u043e\u0447\u0438\u0442\u0430\u0439\u0442\u0435 \u0435\u0449\u0451 \u043d\u0435\u043c\u043d\u043e\u0433\u043e \u0438\u043b\u0438 \u0434\u043e\u0431\u0430\u0432\u044c\u0442\u0435 \u043a\u043d\u0438\u0433\u0438 \u0432 \u0441\u043f\u0438\u0441\u043a\u0438.',
        };
    }

    async buildHiddenDiscoveryShelfV2(user = null, limit = 8, context = null) {
        const hiddenBookUids = Array.from(this.getHiddenDiscoveryBooks(user));
        const readBookUids = (context && context.readBookUids ? context.readBookUids : this.getPersonalReadBookSet(user, []));
        const items = [];

        for (const bookUid of hiddenBookUids.slice().reverse()) {
            const book = await this.getBookRecordByUid(bookUid);
            if (!book)
                continue;

            items.push(Object.assign({}, book, {
                discoveryReason: '\u0421\u043a\u0440\u044b\u0442\u043e \u0438\u0437 \u043f\u0435\u0440\u0441\u043e\u043d\u0430\u043b\u044c\u043d\u044b\u0445 \u0432\u0438\u0442\u0440\u0438\u043d',
                discoveryRead: readBookUids.has(bookUid),
            }));

            if (items.length >= limit)
                break;
        }

        return {
            id: 'hidden-books',
            title: '\u0421\u043a\u0440\u044b\u0442\u044b\u0435 \u0440\u0435\u043a\u043e\u043c\u0435\u043d\u0434\u0430\u0446\u0438\u0438',
            subtitle: '\u041a\u043d\u0438\u0433\u0438, \u043a\u043e\u0442\u043e\u0440\u044b\u0435 \u0432\u044b \u0441\u043a\u0440\u044b\u043b\u0438 \u0438\u0437 \u043f\u0435\u0440\u0441\u043e\u043d\u0430\u043b\u044c\u043d\u044b\u0445 \u0432\u0438\u0442\u0440\u0438\u043d',
            source: 'personal',
            sourceName: '\u0414\u043b\u044f \u0432\u0430\u0441',
            updatedAt: Date.now(),
            items,
            emptyMessage: '\u0417\u0434\u0435\u0441\u044c \u0431\u0443\u0434\u0443\u0442 \u043a\u043d\u0438\u0433\u0438, \u043a\u043e\u0442\u043e\u0440\u044b\u0435 \u0432\u044b \u043e\u0442\u043c\u0435\u0442\u0438\u043b\u0438 \u043a\u0430\u043a \u043d\u0435\u0438\u043d\u0442\u0435\u0440\u0435\u0441\u043d\u044b\u0435.',
        };
    }

    async getPersonalDiscoveryShelvesV2(userId = '', profileAccessToken = '', limit = 8, options = {}) {
        const normalizedUserId = String(userId || '').trim();
        if (!normalizedUserId)
            return [];

        const user = await this.getEffectiveUser(normalizedUserId, profileAccessToken);
        if (!user || user.blocked)
            return [];

        if (user.passwordHash && await this.getProfileSessionUser(profileAccessToken) !== user.id)
            return [];

        const lists = await this.readingListStore.getLists(user.id, {});
        const context = {
            lists,
            progressMap: (user.readerProgress && typeof(user.readerProgress) === 'object' ? user.readerProgress : {}),
            readBookUids: this.getPersonalReadBookSet(user, lists),
        };

        const shelves = [
            await this.buildContinueReadingShelfV2(user, limit, context),
            await this.buildFromReadingListsShelfV2(user, limit, context),
            await this.buildUnfinishedSeriesShelfV2(user, limit, context),
        ];

        if (options && options.personalSimilarEnabled !== false && user.personalRecommendationsEnabled !== false) {
            const similarLimit = Math.max(limit, Math.min(parseInt(options.personalSimilarLimit, 10) || Math.max(limit, 16), 96));
            shelves.push(await this.buildSimilarBooksShelfV2(user, similarLimit, context));
        }

        shelves.push(await this.buildHiddenDiscoveryShelfV2(user, limit, context));

        return shelves;
    }

    async getBookRecordByUid(bookUid) {
        const rows = this.db.booksByUids ? await this.db.booksByUids([bookUid])
            : await this.db.select({table:'book',where:`@@hash('_uid', ${this.db.esc(bookUid)})`});
        return (rows.length ? rows[0] : null);
    }

    sortReadingListBooks(books = [], order = []) {
        const orderMap = new Map(order.map((uid, index) => [uid, index]));
        return books.sort((a, b) => {
            const ai = orderMap.has(a._uid) ? orderMap.get(a._uid) : Number.MAX_SAFE_INTEGER;
            const bi = orderMap.has(b._uid) ? orderMap.get(b._uid) : Number.MAX_SAFE_INTEGER;
            if (ai !== bi)
                return ai - bi;

            return (a.title || '').localeCompare(b.title || '', 'ru');
        });
    }

    async buildUserReadingSummary(user = null, limit = 6) {
        const progressMap = (user && user.readerProgress && typeof(user.readerProgress) === 'object'
            ? user.readerProgress
            : {});

        const rows = Object.entries(progressMap)
            .map(([bookUid, progress]) => ({
                bookUid: String(bookUid || '').trim(),
                progress: Object.assign({percent: 0, sectionId: '', updatedAt: '', hidden: false}, progress || {}),
            }))
            .filter((item) => item.bookUid && isReadingInProgress(item.progress))
            .sort((a, b) => String(b.progress.updatedAt || '').localeCompare(String(a.progress.updatedAt || '')))
            .slice(0, Math.max(0, limit));

        const result = [];
        for (const item of rows) {
            const book = await this.getBookRecordByUid(item.bookUid);
            if (!book)
                continue;

            result.push({
                bookUid: item.bookUid,
                title: book.title || 'Без названия',
                author: book.author || '',
                series: book.series || '',
                serno: book.serno || '',
                ext: book.ext || '',
                librate: book.librate || 0,
                del: book.del || 0,
                genre: book.genre || '',
                publishedYear: previewMetadata.year(book.publishedYear) || previewMetadata.year(book.year),
                percent: Math.max(0, Math.min(1, Number(item.progress.percent || 0) || 0)),
                sectionId: String(item.progress.sectionId || '').trim(),
                pageIndex: Math.max(0, Math.round(Number(item.progress.pageIndex || 0) || 0)),
                textOffset: Math.max(-1, Math.round(Number(item.progress.textOffset || -1) || -1)),
                textSnippet: String(item.progress.textSnippet || '').trim(),
                updatedAt: String(item.progress.updatedAt || '').trim(),
            });
        }

        return {
            count: Object.values(progressMap).filter(isReadingInProgress).length,
            items: result,
        };
    }

    async getUserReadingLibrary(user = null, options = {}) {
        this.checkMyState();

        const progressMap = (user && user.readerProgress && typeof(user.readerProgress) === 'object'
            ? user.readerProgress
            : {});
        const state = ['reading', 'read', 'hidden', 'all'].includes(String(options.state || '').trim())
            ? String(options.state || '').trim()
            : 'reading';
        const query = String(options.query || '').trim().toLowerCase();
        const sort = String(options.sort || 'updatedDesc').trim();
        const limit = Math.max(1, Math.min(500, Number(options.limit || 200) || 200));
        const offset = Math.max(0, Math.trunc(Number(options.offset) || 0));

        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        const restriction = profileGenreFilter.normalizeFilter(user?.genreFilter, {isAdmin: !!user?.isAdmin});
        const filterActive = profileGenreFilter.isActive(restriction);

        const counters = {
            all: 0,
            reading: 0,
            read: 0,
            hidden: 0,
        };
        const rawRows = Object.entries(progressMap)
            .map(([bookUid, progress]) => {
                bookUid = String(bookUid || '').trim();
                if (!bookUid || (progress && progress.relinkedTo))
                    return null;
                const normalizedProgress = Object.assign({percent: 0, sectionId: '', updatedAt: '', hidden: false}, progress || {});
                const percent = Math.max(0, Math.min(1, Number(normalizedProgress.percent || 0) || 0));
                const hidden = normalizedProgress.hidden === true;
                const rowState = hidden ? 'hidden' : (percent >= READ_PERCENT ? 'read' : 'reading');
                return {
                    bookUid,
                    progress: Object.assign(normalizedProgress, {percent, hidden}),
                    state: rowState,
                };
            })
            .filter(Boolean);

        const items = [];
        for (const item of rawRows) {
            const book = await this.getBookRecordByUid(item.bookUid);
            if (filterActive && (!book || !profileGenreFilter.allowsBook(restriction, book)))
                continue;
            counters.all++;
            counters[item.state]++;
            if (!(item.state === state || (state === 'all' && (options.excludeHidden !== true || item.state !== 'hidden'))))
                continue;
            const unavailable = !book;
            const metadata = book || {};
            const savedTitle = String(item.progress.bookTitle || '').trim();
            const savedAuthor = String(item.progress.bookAuthor || '').trim();
            const savedSeries = String(item.progress.bookSeries || '').trim();
            const savedExt = String(item.progress.bookExt || '').trim();

            const resultItem = {
                bookUid: item.bookUid,
                title: unavailable ? (savedTitle || 'Книга недоступна') : (metadata.title || 'Без названия'),
                author: unavailable ? savedAuthor : (metadata.author || ''),
                series: unavailable ? savedSeries : (metadata.series || ''),
                serno: metadata.serno || '',
                ext: unavailable ? savedExt : (metadata.ext || ''),
                librate: metadata.librate || 0,
                del: metadata.del || 0,
                genre: metadata.genre || '',
                publishedYear: previewMetadata.year(metadata.publishedYear) || previewMetadata.year(metadata.year),
                unavailable,
                percent: item.progress.percent,
                hidden: item.progress.hidden === true,
                state: item.state,
                sectionId: String(item.progress.sectionId || '').trim(),
                revision: Number(item.progress.revision) || 0,
                textSnippet: String(item.progress.textSnippet || '').trim().slice(0, 240),
                updatedAt: String(item.progress.updatedAt || '').trim(),
            };
            if (query) {
                const haystack = `${resultItem.title} ${resultItem.author} ${resultItem.series}`.toLowerCase();
                if (!haystack.includes(query))
                    continue;
            }
            items.push(resultItem);
        }

        const compareText = (a, b, field) => String(a[field] || '').localeCompare(String(b[field] || ''), 'ru');
        items.sort((a, b) => {
            switch (sort) {
                case 'updatedAsc':
                    return String(a.updatedAt || '').localeCompare(String(b.updatedAt || ''));
                case 'titleAsc':
                    return compareText(a, b, 'title');
                case 'authorAsc':
                    return compareText(a, b, 'author') || compareText(a, b, 'title');
                case 'progressDesc':
                    return (Number(b.percent || 0) - Number(a.percent || 0)) || String(b.updatedAt || '').localeCompare(String(a.updatedAt || ''));
                case 'progressAsc':
                    return (Number(a.percent || 0) - Number(b.percent || 0)) || String(b.updatedAt || '').localeCompare(String(a.updatedAt || ''));
                case 'updatedDesc':
                default:
                    return String(b.updatedAt || '').localeCompare(String(a.updatedAt || ''));
            }
        });

        return {
            state,
            query,
            sort,
            progressGeneration: Math.max(0, parseInt(user && user.readerProgressGeneration, 10) || 0),
            counters,
            count: items.length,
            items: items.slice(offset, offset + limit),
        };
    }

    async getUserProfiles(currentUserId = '', {includeTotpStatus = false, profileAccessToken = '', profileProof} = {}) {
        this.checkMyState();

        const {users, currentUser} = await this.readingListStore.getUsers(currentUserId);
        const sessionUserId = profileAccessToken && await this.getProfileSessionUser(profileAccessToken,profileProof);
        const includeAdminDetails = includeTotpStatus || !!sessionUserId && users.some(user => user.id === sessionUserId && user.isAdmin && !user.blocked);
        const profileGenreFilter = require('../../shared/ProfileGenreFilter');
        const genreFilterPresets = includeAdminDetails ? await this.readingListStore.getGenreFilterPresets() : undefined;
        return {
            users: users
                .filter(item => includeAdminDetails || !item.blocked)
                .map((item) => ({
                    id: item.id,
                    name: getUserDisplayName(item),
                    login: item.login || '',
                    requiresLogin: !!item.passwordHash,
                    ...(includeAdminDetails ? {otpEnabled:!!item.profileTotp, otpRequired:item.otpRequired === true, blocked:item.blocked === true} : {}),
                    anonymousProfile: isAnonymousDefaultUser(item),
                    isAdmin: !!item.isAdmin,
                    opdsEnabled: item.opdsEnabled !== false,
                    opdsAuthEnabled: item.opdsAuthEnabled === true,
                    genreFilter: profileGenreFilter.normalizeFilter(item.genreFilter, {isAdmin: !!item.isAdmin}),
                    currentReadingCount: Object.values(item.readerProgress || {}).filter(isReadingInProgress).length,
                    createdAt: item.createdAt,
                    updatedAt: item.updatedAt,
                }))
                .sort((a, b) => a.name.localeCompare(b.name, 'ru')),
            currentUserId: (currentUser && (includeAdminDetails || !currentUser.blocked) ? currentUser.id : ''),
            ...(includeAdminDetails ? {genreFilterPresets} : {}),
        };
    }

    hashProfilePassword(login, password) {
        return require('./ProfilePassword').hash(password);
    }

    get profileSessions() {
        return this.profileSessionStore ||= new ProfileSessions();
    }

    createProfileSession(userId) {
        if (this.profileTransport)
            return this.profileTransport.profileRequest('issue',{user:userId}).then(token=>{
                this.serverActivity?.record(userId, 'logins');
                return token;
            });
        const token = utils.randomHexString(profileSessionTokenBytes);
        this.profileSessions.create(token,userId);
        this.serverActivity?.record(userId, 'logins');
        return token;
    }

    getProfileSessionUser(token = '', proof) {
        const key = String(token || '').trim();
        if (this.profileTransport) {
            if (!/^[0-9a-f]{48}$/.test(key)) return '';
            return this.profileTransport.profileProofUser(key,proof) ?? this.profileTransport.profileRequest('check',{token:key});
        }
        const user = key.length === profileSessionTokenBytes*2 ? this.profileSessions.user(key) : '';
        if (!user) this.pendingProfileTotp?.delete(key);
        return user;
    }

    closeProfileSession(token = '') {
        const key = String(token || '').trim();
        if (this.profileTransport)
            return /^[0-9a-f]{48}$/.test(key) ? this.profileTransport.profileRequest('close',{token:key}).then(()=>({success:true}))
                : {success:true};
        if (key.length === profileSessionTokenBytes*2) this.profileSessions.delete(key);
        this.pendingProfileTotp?.delete(key);
        return {success: true};
    }

    async getEffectiveUser(userId = '', profileAccessToken = '', profileProof) {
        const sessionUserId = await this.getProfileSessionUser(profileAccessToken,profileProof);
        if (sessionUserId)
            return await this.readingListStore.getUser(sessionUserId);

        const requestedUser = await this.readingListStore.getUser(userId);
        if (requestedUser && !requestedUser.passwordHash)
            return requestedUser;

        return requestedUser;
    }

    async requireAuthorizedUser(userId = '', profileAccessToken = '', {identityOnly = false, exactId = false, profileProof} = {}) {
        const requestedUser = exactId && userId ? await this.readingListStore.getUserIdentity(userId, 'id')
            : identityOnly ? await this.readingListStore.getUserIdentity(userId)
            : await this.readingListStore.getUser(userId);
        if (!requestedUser || requestedUser.blocked) throw new Error('need_profile_login');
        if (!this.readingListStore.profileAuthPolicy?.otpRequired && !requestedUser.passwordHash && (!exactId || !profileAccessToken))
            return requestedUser;

        const sessionUserId = await this.getProfileSessionUser(profileAccessToken,profileProof);
        if (!sessionUserId || sessionUserId !== requestedUser.id)
            throw new Error('need_profile_login');

        return requestedUser;
    }

    async getBackgroundTasks(userId, token) {
        const user = await this.requireAuthorizedUser(userId,token);
        const tasks = require('./BackgroundTasks').list(user);
        const {getReaderSpeech} = require('./ReaderSpeech');
        const speech = getReaderSpeech(this.config);
        for (const job of speech.jobs.values()) {
            if (!user.isAdmin && !job.users.has(user.id)) continue;
            const state = speech.describe(job);
            tasks.push({id:job.id,kind:'speech',title:'Озвучка книги',state:state.state,phase:state.phase,
                progress:state.progress,remainingSeconds:state.remainingSeconds,queuePosition:state.queuePosition,error:state.error});
        }
        return {tasks,resources:user.isAdmin ? require('./ResourceRuntime').snapshot() : null,
            audit:user.isAdmin ? this.libraryAudit?.describe() || null : null,
            isbnIndex:user.isAdmin && this.db ? await this.getIsbnIndex().status() : null,isAdmin:!!user.isAdmin};
    }

    getIsbnIndex() {
        if (!this.libraryIsbnIndex) this.libraryIsbnIndex = new (require('./LibraryIsbnIndex'))(this);
        return this.libraryIsbnIndex;
    }

    async manageIsbnIndex(userId, token, operation, options = {}) {
        await this.requireAdmin(userId,token);
        this.checkMyState();
        const index = this.getIsbnIndex();
        if (operation === 'start') return index.start(options);
        if (operation === 'cancel') {index.cancel(); return index.status();}
        throw new Error('Неизвестное действие индекса ISBN');
    }

    async personalLibraryUser(userId, token) {
        const user = userId && await this.readingListStore.getExactProfileIdentity(userId);
        if (!user || user.blocked || isAnonymousDefaultUser(user)
            || (user.passwordHash || token || this.readingListStore.profileAuthPolicy?.otpRequired) && await this.getProfileSessionUser(token) !== user.id)
            throw new Error('need_profile_login');
        return user;
    }

    async profileNotifications(request) {
        const authorize = () => this.personalLibraryUser(request.userId, request.profileAccessToken);
        const user = await authorize();
        const signals = [];
        if (user.isAdmin) {
            await this.requireAdmin(user.id,request.profileAccessToken);
            const version = this.config.latestVersion;
            if (version && compareReleaseVersions(version,this.config.version)>0)
                signals.push({id:'update:'+version,kind:'update',title:'Доступна версия '+version});
            const policy = await this.backupVault?.policy();
            if (policy?.lastError) signals.push({id:'backup:'+(policy.lastScheduledAt||''),kind:'backup',title:'Не удалось создать резервную копию по расписанию',body:'Проверьте хранилище и настройки резервного копирования.'});
            if (this.indexFailureAt) signals.push({id:'index:'+this.indexFailureAt,kind:'index',title:'Не удалось обновить индекс каталога',body:'Проверьте журнал индексации.'});
            const bot = this.telegramBot?.status();
            if (bot?.enabled && bot.error) signals.push({id:'integration:telegram',kind:'integration',title:'Telegram-бот сообщает об ошибке',body:'Проверьте подключение в настройках интеграций.'});
            this.notificationStorageCheck ||= require('./DataStorageWarning').detect(this.config.dataDir);
            const storage = await this.notificationStorageCheck;
            if (storage) signals.push({id:'storage:'+storage.filesystem,kind:'storage',title:'Проверьте хранилище профилей',body:storage.reason});
        }
        const reply = await this.readingListStore.notifications(user.id,request,signals,authorize);
        await authorize();
        return reply;
    }

    async recordNotification(owner,event) {
        try {await this.readingListStore.recordNotification(owner,event);}
        catch {log(LM_WARN,'Не удалось сохранить уведомление профиля');}
    }

    async libraryFollowAction(userId, token, operation, payload = {}) {
        const user = await this.personalLibraryUser(userId,token);
        this.checkMyState();
        if (!this.libraryFollows) this.libraryFollows = new (require('./LibraryFollows'))(this);
        const authorize = () => this.personalLibraryUser(user.id,token);
        const result = operation === 'list' ? await this.libraryFollows.list(user.id,payload.refresh === true,payload)
            : await this.libraryFollows.change(user.id,operation,payload,authorize);
        await authorize();
        return result;
    }

    async auditLibrary(userId, token, operation, options = {}) {
        await this.requireAdmin(userId,token);
        this.checkMyState();
        if (!this.libraryAudit) this.libraryAudit = new (require('./LibraryAudit'))(this);
        if (operation === 'start') return this.libraryAudit.start(options);
        if (operation === 'cancel') return this.libraryAudit.cancel();
        throw new Error('Неизвестное действие проверки библиотеки');
    }

    async requireAdmin(userId = '', profileAccessToken = '') {
        const user = await this.requireAuthorizedUser(userId, profileAccessToken);
        if (!user.isAdmin)
            throw new Error('Только администратор может управлять профилями');
        return user;
    }

    async getCurrentUserProfile(userId = '', profileAccessToken = '', profileProof) {
        this.checkMyState();

        const requestedUser = await this.getEffectiveUser(userId, profileAccessToken,profileProof);
        const user = !requestedUser || requestedUser.blocked ? await this.readingListStore.getUser('default') : requestedUser;
        const anonymousProfile = isAnonymousDefaultUser(user);
        const otpPolicyRequired = this.readingListStore.profileAuthPolicy?.otpRequired === true;
        const profileAuthorized = (!user.blocked && !anonymousProfile && (!user.passwordHash && !otpPolicyRequired || await this.getProfileSessionUser(profileAccessToken,profileProof) === user.id));
        const readingSummary = (profileAuthorized ? await this.buildUserReadingSummary(user, 48) : {count: 0, items: []});
        return {
            currentUserId: user.id,
            profileAuthorized,
            currentUserProfile: {
                id: user.id,
                name: getUserDisplayName(user),
                login: user.login || '',
                hasPassword: !!user.passwordHash,
                otpEnabled: profileAuthorized && !!user.profileTotp,
                otpRequired: profileAuthorized && (otpPolicyRequired || user.otpRequired === true),
                anonymousProfile,
                isAdmin: !!user.isAdmin,
                emailTo: (profileAuthorized ? user.emailTo || '' : ''),
                telegramChatId: (profileAuthorized ? user.telegramChatId || '' : ''),
                defaultDownloadFormat: profileAuthorized ? bookFormats.normalize(user.defaultDownloadFormat) : 'original',
                defaultEmailFormat: profileAuthorized ? bookFormats.preference(user, 'email') : 'original',
                defaultTelegramFormat: profileAuthorized ? bookFormats.preference(user, 'telegram') : 'original',
                defaultOpdsFormat: profileAuthorized ? bookFormats.preference(user, 'opds') : 'original',
                emailAsZip: profileAuthorized && user.emailAsZip === true,
                telegramAsZip: profileAuthorized && user.telegramAsZip === true,
                personalRecommendationsEnabled: user.personalRecommendationsEnabled !== false,
                opdsEnabled: user.opdsEnabled !== false,
                opdsAuthEnabled: user.opdsAuthEnabled === true,
                genreFilter: require('../../shared/ProfileGenreFilter').normalizeFilter(user.genreFilter, {isAdmin: !!user.isAdmin}),
                overviewShelfLayout: profileAuthorized ? user.overviewShelfLayout || [] : [],
                uiPreferences: profileAuthorized ? user.uiPreferences || {} : null,
                readerPreferences: (profileAuthorized ? this.readingListStore.normalizeReaderPreferences(user.readerPreferences) : null),
                currentReading: readingSummary.items,
                currentReadingCount: readingSummary.count,
            },
        };
    }

    async loginUserProfile(login = '', password = '', otp = '', options = {}) {
        this.checkMyState();
        const store = this.readingListStore;
        return withFileTransaction(store.file, async() => {
            const username = store.normalizeLogin(login);
            let authenticated;
            if (this.profileTransport) {
                if (username.length > 64) throw invalidProfileCredentials();
                authenticated = await this.authenticateNativeProfile({
                    source:'registry',file:path.resolve(store.file),login:username.toWellFormed(),
                },password,otp,options);
            }
            if (!authenticated || authenticated.state === 'legacy') {
                const user = await store.getProfileCredentials(username, true);
                if (!user?.passwordHash || user.blocked) throw invalidProfileCredentials();
                const result = this.profileTransport
                    ? await this.authenticateNativeProfile({source:'profile',profile:{...user,id:user.id.toWellFormed()}},password,otp,options)
                    : await this.authenticateProfile(user,password,otp,options);
                authenticated = {...result,userId:user.id};
            }
            const {userId,patch,deviceGrant} = authenticated;
            if (patch && Object.keys(patch).length) await store.updateProfileCredentials(userId, patch);
            return {
                userId,
                profileAccessToken: await this.createProfileSession(userId),
                ...(deviceGrant ? {trustedDeviceToken:deviceGrant.token, trustedDeviceMaxAge:deviceGrant.maxAgeSeconds} : {}),
            };
        });
    }

    async authenticateNativeProfile(source, password, otp, {trustedDeviceToken, rememberDevice}) {
        password = String(password || '').toWellFormed();
        if (Buffer.byteLength(password) > profilePassword.maxPasswordBytes) throw invalidProfileCredentials();
        const keyFile = path.resolve(new SecretStore(this.readingListStore.config).keyFile);
        const result = await profilePassword.withScrypt(()=>this.profileTransport.profileLogin({
            ...source,keyFile,password,
            otp:typeof otp === 'string' && otp.length <= 64 ? otp.toWellFormed() : null,
            trustedDeviceToken:typeof trustedDeviceToken === 'string' && trustedDeviceToken.length === 64
                ? trustedDeviceToken.toWellFormed() : '',
            rememberDevice:!!rememberDevice,
        }));
        switch (result.state) {
            case 'accepted': return result;
            case 'legacy': return result;
            case 'denied': throw invalidProfileCredentials();
            case 'needOtp': throw needProfileOtp();
            case 'needOtpSetup': throw needProfileOtpSetup();
            default: throw new Error('Некорректный ответ проверки входа в профиль');
        }
    }

    async authenticateProfile(user, password, otp, {trustedDeviceToken, rememberDevice}) {
        if (!await profilePassword.verify(user.passwordHash, user.login, password))
            throw invalidProfileCredentials();
        if (user.otpRequired && !user.profileTotp) throw needProfileOtpSetup();
        const patch = {};
        const canUseTrust = trustedDevices.available(user.profileAuthPolicy);
        let deviceGrant;
        if (user.profileTotp && otp === '') {
            const trusted = canUseTrust && await trustedDevices.recognizes(user.profileTrustedDevices,trustedDeviceToken);
            if (!trusted) throw needProfileOtp();
        } else if (user.profileTotp) {
            const remember = canUseTrust && rememberDevice && /^\d{6}$/.test(otp)
                ? trustedDevices.remember(user.profileTrustedDevices,trustedDeviceToken,user.profileAuthPolicy.trustedBrowserDays)
                : undefined;
            const result = await this.verifyProfileSecondFactor(user,otp,remember);
            patch.profileTotp = result.state;
            deviceGrant = result.grant;
            if (deviceGrant) patch.profileTrustedDevices = deviceGrant.devices;
        }
        if (profilePassword.isLegacy(user.passwordHash)) patch.passwordHash = await profilePassword.hash(password);
        return {patch,deviceGrant};
    }

    async saveProfileCredentials(userId, patch, authorize = () => {}) {
        const store = this.readingListStore;
        if (this.profileTransport && await readerProgressJournal.writeProfileCredentials(
            store.file,store.progressFile,userId,patch,authorize,
        )) return;
        await store.updateProfileCredentials(userId,patch,authorize);
    }

    async enrollRequiredProfileTotp(operation, {login = '', password = '', enrollmentId, code} = {}) {
        this.checkMyState();
        const store = this.readingListStore;
        return withFileTransaction(store.file, async() => {
            const user = await store.getProfileCredentials(store.normalizeLogin(login), true);
            if (!user?.passwordHash || user.blocked || !await profilePassword.verify(user.passwordHash, user.login, password))
                throw invalidProfileCredentials();
            if (!user.otpRequired || user.profileTotp)
                throw new Error('Войдите в профиль заново');
            const pending = this.pendingRequiredProfileTotp ??= new ProfileTotpEnrollments(this.profileSessions,true,this.profileTransport);
            if (operation === 'start') {
                const now = Date.now();
                if (!await pending.prepare(user.id,now)) throw new Error('Повторите настройку позже');
                const id = utils.randomHexString(24);
                const params = await profileTotp.start(user.login);
                await pending.create(id,user.id,params.secret,now);
                return {...params, enrollmentId:id};
            }
            if (operation !== 'enable') throw new Error('Неизвестное действие с двухфакторной защитой');
            const {state, recoveryCodes} = await this.confirmProfileTotpSetup(pending, enrollmentId, user.id, code);
            const patch = {profileTotp:state};
            if (profilePassword.isLegacy(user.passwordHash)) patch.passwordHash = await profilePassword.hash(password);
            await this.saveProfileCredentials(user.id, patch);
            await this.revokeUserSessions(user.id);
            return {userId:user.id, profileAccessToken:await this.createProfileSession(user.id), recoveryCodes};
        });
    }

    async confirmProfileTotpSetup(pending, key, userId, code) {
        const secret = typeof key === 'string' && key.length === profileSessionTokenBytes*2
            ? await pending.secret(key,userId,Date.now()) : undefined;
        if (!secret)
            throw new Error('Начните настройку двухфакторной защиты заново');
        const accepted = await profileTotp.confirm(new SecretStore(this.readingListStore.config),userId,secret,code);
        if (!accepted) {
            await pending.failed(key,userId);
            throw invalidProfileCredentials();
        }
        return accepted;
    }

    async verifyProfileTotp(user, code) {
        return (await this.verifyProfileSecondFactor(user,code)).state;
    }

    get profileTotpAttempts() {
        return this.profileTotpAttemptStore ??= new ProfileTotpAttempts(
            this.profileTransport ? null : this.profileSessions.native,this.profileTransport,
        );
    }

    async verifyProfileSecondFactor(user, code, remember) {
        const attempts = this.profileTotpAttempts;
        const now = Date.now();
        if (!await attempts.allows(user.id,now)) throw invalidProfileCredentials();
        const accepted = await profileTotp.consumeWithTrust(new SecretStore(this.readingListStore.config),user.id,user.profileTotp,code,now,remember);
        if (!accepted) {
            await attempts.failed(user.id,now);
            throw invalidProfileCredentials();
        }
        await attempts.delete(user.id);
        return accepted;
    }

    async profileTotpAction(userId, profileAccessToken, operation, payload = {}) {
        const token = String(profileAccessToken || '').trim();
        const store = this.readingListStore;
        const authorize = async () => {
            if (!token || !userId || await this.getProfileSessionUser(token) !== userId)
                throw new Error('need_profile_login');
        };
        if (operation === 'status') {
            return withFileTransaction(store.file, async() => {
                const identity = await this.personalLibraryUser(userId, token);
                const user = await store.getProfileCredentials(identity.id);
                if (token) await authorize();
                return {otpEnabled:!!user.profileTotp, otpRequired:user.otpRequired, recoveryCodesRemaining:user.profileTotp?.recoveryHashes.length || 0,
                    opdsAppPasswordSet:user.opdsAppPasswordSet, hasPassword:!!(user.passwordHash && user.login),
                    trustedDeviceCount:user.profileTrustedDevices.length};
            });
        }
        await authorize();
        return withFileTransaction(store.file, async() => {
            const user = await store.getProfileCredentials(userId);
            await authorize();
            if (!user?.passwordHash || !user.login) throw new Error('Для защиты нужен локальный профиль с логином и паролем');
            const status = {otpEnabled:!!user.profileTotp, otpRequired:user.otpRequired, recoveryCodesRemaining:user.profileTotp?.recoveryHashes.length || 0,
                opdsAppPasswordSet:user.opdsAppPasswordSet, trustedDeviceCount:user.profileTrustedDevices.length};
            if (!await profilePassword.verify(user.passwordHash, user.login, payload?.password))
                throw invalidProfileCredentials();
            await authorize();
            if (operation === 'start' || operation === 'enable') {
                if (status.otpEnabled) throw new Error('Двухфакторная защита уже включена');
                const pending = this.pendingProfileTotp ??= new ProfileTotpEnrollments(this.profileSessions,false,this.profileTransport);
                if (operation === 'start') {
                    if (!await pending.prepare(token,Date.now())) throw new Error('Повторите настройку позже');
                    const params = await profileTotp.start(user.login);
                    await authorize();
                    await pending.create(token,userId,params.secret,Date.now());
                    return params;
                }
                const {state, recoveryCodes} = await this.confirmProfileTotpSetup(pending, token, userId, payload?.code);
                await this.saveProfileCredentials(userId, {profileTotp:state}, authorize);
                await pending.delete(token);
                await this.revokeUserSessions(userId, token);
                await authorize();
                return {...status, otpEnabled:true, recoveryCodesRemaining:recoveryCodes.length, recoveryCodes};
            }
            if (operation === 'create-opds-password' || operation === 'revoke-opds-password') {
                const state = user.profileTotp ? await this.verifyProfileTotp(user, payload?.code) : null;
                const result = await store.manageOpdsAppPassword(userId, operation, {profileTotp:state, authorize});
                await authorize();
                return {...status, recoveryCodesRemaining:state?.recoveryHashes.length ?? status.recoveryCodesRemaining, ...result};
            }
            if (!['disable', 'regenerate-recovery', 'revoke-trusted-devices'].includes(operation))
                throw new Error('Неизвестное действие с двухфакторной защитой');
            if (!status.otpEnabled) throw new Error('Двухфакторная защита не включена');
            if (operation === 'disable' && status.otpRequired) throw new Error('OTP обязателен по настройке администратора');
            const state = await this.verifyProfileTotp(user, payload?.code);
            if (operation === 'revoke-trusted-devices') {
                await this.saveProfileCredentials(userId, {profileTotp:state, profileTrustedDevices:[]}, authorize);
                await this.revokeUserSessions(userId, token);
                await authorize();
                return {...status, recoveryCodesRemaining:state.recoveryHashes.length, trustedDeviceCount:0};
            }
            if (operation === 'disable') {
                await this.saveProfileCredentials(userId, {profileTotp:null}, authorize);
                await this.revokeUserSessions(userId, token);
                await authorize();
                return {...status, otpEnabled:false, recoveryCodesRemaining:0, trustedDeviceCount:0};
            }
            const {recoveryCodes, recoveryHashes} = await profileTotp.newRecoveryCodes(userId);
            await this.saveProfileCredentials(userId, {profileTotp:{...state, recoveryHashes}, profileTrustedDevices:[]}, authorize);
            await this.revokeUserSessions(userId, token);
            await authorize();
            return {...status, recoveryCodesRemaining:recoveryCodes.length, recoveryCodes, trustedDeviceCount:0};
        });
    }

    async withAdminProfileTotpChange(adminId, adminToken, targetUserId, password, otp, change) {
        this.checkMyState();
        const authorize = async () => {
            if (!adminId || await this.getProfileSessionUser(adminToken) !== adminId)
                throw new Error('need_profile_login');
        };
        await authorize();
        const store = this.readingListStore;
        return withFileTransaction(store.file, async() => {
            const admin = await store.getProfileCredentials(adminId);
            await authorize();
            if (!admin?.isAdmin) throw new Error('Только администратор может управлять профилями');
            if (admin.id === targetUserId) throw new Error('Свою двухфакторную защиту можно отключить в настройках своего профиля');
            if (!admin.login || !admin.passwordHash || !await profilePassword.verify(admin.passwordHash, admin.login, password))
                throw invalidProfileCredentials();
            await authorize();
            const adminTotp = admin.profileTotp ? await this.verifyProfileTotp(admin, otp) : null;
            return change(store, admin, adminTotp, authorize);
        });
    }

    async resetUserProfileTotp(adminId, adminToken, targetUserId, password, otp) {
        return this.withAdminProfileTotpChange(adminId, adminToken, targetUserId, password, otp, async(store, admin, adminTotp, authorize) => {
            const result = await store.resetProfileTotp(admin.id, targetUserId, adminTotp, authorize);
            await this.revokeUserSessions(result.userId);
            await this.profileTotpAttempts.delete(result.userId);
            this.addAdminEvent('warn', 'security', 'Сброшена двухфакторная защита профиля',
                {adminId:admin.id, userId:result.userId});
            return result;
        });
    }

    async setUserProfileTotpRequired(adminId, adminToken, targetUserId, required, password, otp) {
        if (typeof required !== 'boolean') throw new Error('Укажите требование OTP');
        return this.withAdminProfileTotpChange(adminId, adminToken, targetUserId, password, otp, async(store, admin, adminTotp, authorize) => {
            const {changed, ...result} = await store.setProfileTotpRequired(admin.id, targetUserId, required, adminTotp, authorize);
            if (changed) {
                await this.clearRequiredProfileTotpEnrollment(result.userId);
                if (required) await this.revokeUserSessions(result.userId);
                this.addAdminEvent('warn', 'security', required ? 'OTP обязателен для профиля' : 'Требование OTP для профиля снято',
                    {adminId:admin.id, userId:result.userId});
            }
            return result;
        });
    }

    async setProfileAuthPolicy(adminId, adminToken, policy, password, otp) {
        if (!profileAuthPolicy.valid(policy)) throw new Error(`Срок доверия должен быть целым числом от 1 до ${profileAuthPolicy.maximumTrustedBrowserDays} дней`);
        return this.withAdminProfileTotpChange(adminId, adminToken, null, password, otp, async(store, admin, adminTotp, authorize) => {
            const {activatingOtp, ...result} = await store.setProfileAuthPolicy(admin.id, policy, adminTotp, authorize, isAnonymousDefaultUser);
            if (activatingOtp) {
                const keep = String(adminToken || '').trim();
                await this.clearProfileSessions(keep);
            }
            if (!policy.otpRequired) await this.pendingRequiredProfileTotp?.clear();
            this.addAdminEvent('warn', 'security', 'Изменены правила входа в профили', {adminId:admin.id, ...result.profileAuthPolicy});
            return result;
        });
    }

    async createUserProfile(profile = {}) {
        this.checkMyState();
        const user = await this.readingListStore.createUser(profile);
        return {user:_.omit(user, ['passwordHash', 'profileTotp', 'opdsAppPasswordHash', 'profileTrustedDevices'])};
    }

    async updateUserProfile(userId, patch = {}, options = {}) {
        this.checkMyState();
        return withFileTransaction(this.readingListStore.file, async() => {
            const previous = await this.readingListStore.getUser(userId);
            const user = await this.readingListStore.updateUser(userId, patch, options);
            if(previous.telegramChatId!==user.telegramChatId)this.telegramBot?.cancelDeliveries(userId);
            if (previous.passwordHash !== user.passwordHash || previous.login !== user.login)
                await this.revokeUserSessions(userId);
            return {user:_.omit(user, ['passwordHash', 'profileTotp', 'opdsAppPasswordHash', 'profileTrustedDevices'])};
        });
    }

    async setUserGenreFilter(userId, profileAccessToken, targetUserId, genreFilter) {
        this.checkMyState();
        const admin = await this.requireAdmin(userId, profileAccessToken);
        return withFileTransaction(this.readingListStore.file, async() => {
            const user = await this.readingListStore.setUserGenreFilter(admin.id, targetUserId, genreFilter);
            return {user:_.omit(user, ['passwordHash', 'profileTotp', 'opdsAppPasswordHash', 'profileTrustedDevices'])};
        });
    }

    async saveGenreFilterPreset(userId, profileAccessToken, preset) {
        this.checkMyState();
        const admin = await this.requireAdmin(userId, profileAccessToken);
        return withFileTransaction(this.readingListStore.file, async() =>
            this.readingListStore.saveGenreFilterPreset(admin.id, preset)
        );
    }

    async deleteGenreFilterPreset(userId, profileAccessToken, presetId) {
        this.checkMyState();
        const admin = await this.requireAdmin(userId, profileAccessToken);
        return withFileTransaction(this.readingListStore.file, async() =>
            this.readingListStore.deleteGenreFilterPreset(admin.id, presetId)
        );
    }

    async deleteUserProfile(userId) {
        this.checkMyState();
        return withFileTransaction(this.readingListStore.file, async() => {
            const result = await this.readingListStore.deleteUser(userId);
            await this.revokeUserSessions(userId);
            return result;
        });
    }

    async setUserProfileBlocked(adminId, adminToken, targetUserId, blocked) {
        this.checkMyState();
        if (typeof blocked !== 'boolean') throw new Error('Укажите состояние профиля');
        const store = this.readingListStore;
        return withFileTransaction(store.file, async() => {
            const admin = await this.requireAdmin(adminId, adminToken);
            const authorize = async () => {
                if (await this.getProfileSessionUser(adminToken) !== admin.id) throw new Error('need_profile_login');
            };
            const {changed, ...result} = await store.setUserBlocked(admin.id, targetUserId, blocked, authorize);
            if (changed) {
                if (blocked) {
                    await this.revokeUserSessions(result.userId);
                    await this.profileTotpAttempts.delete(result.userId);
                    this.telegramBot?.cancelDeliveries(result.userId);
                }
                this.addAdminEvent('warn', 'security', blocked ? 'Профиль заблокирован' : 'Профиль разблокирован',
                    {adminId:admin.id, userId:result.userId});
            }
            return result;
        });
    }

    revokeUserSessions(userId, keepToken = '') {
        if (this.profileTransport) return this.profileTransport.profileRequest('revoke',{user:userId,keep:keepToken});
        this.profileSessions.revoke(userId,keepToken);
        this.pendingProfileTotp?.revoke(userId,keepToken);
        this.clearRequiredProfileTotpEnrollment(userId);
    }

    clearRequiredProfileTotpEnrollment(userId) {
        return this.pendingRequiredProfileTotp?.revoke(userId);
    }

    clearProfileSessions(keep = '') {
        if (this.profileTransport) return this.profileTransport.profileRequest('clear',{keep});
        this.profileSessions.clear(keep);
        this.pendingProfileTotp?.clear(keep);
        if (!keep) this.pendingRequiredProfileTotp?.clear();
    }

    async getOpdsUsers() {
        this.checkMyState();
        return await this.readingListStore.getOpdsUsers();
    }

    async getOpdsUserReadingLibrary(publicId = '', options = {}) {
        this.checkMyState();
        const user = await this.readingListStore.getOpdsUser(publicId);
        if (!user)
            throw new Error('Профиль OPDS не найден');

        return await this.getUserReadingLibrary(user, options);
    }

    async verifyOpdsPassword(publicId = '', login = '', password = '', options) {
        this.checkMyState();
        return await this.readingListStore.verifyOpdsPassword(publicId, login, password, options);
    }

    async getReaderState(userId = '', bookUid = '') {
        this.checkMyState();
        return await this.readingListStore.getReaderState(userId, bookUid);
    }

    async updateUiPreferences(userId, token, patch, initialize) {
        this.checkMyState();
        return withFileTransaction(this.readingListStore.file, async() => {
            const user = await this.personalLibraryUser(userId, token);
            return {uiPreferences: await this.readingListStore.updateUiPreferences(user.id, patch, initialize)};
        });
    }

    async updateReaderPreferences(userId = '', patch = {}) {
        this.checkMyState();
        const preferences = await this.readingListStore.updateReaderPreferences(userId, patch);
        return {preferences};
    }

    async updateDiscoveryPreferences(userId = '', profileAccessToken = '', patch = {}) {
        this.checkMyState();
        const user = await this.requireAuthorizedUser(userId, profileAccessToken);
        const preferences = await this.readingListStore.updateDiscoveryPreferences(user.id, patch);
        return {preferences};
    }

    async recordDiscoveryEvents(userId = '', profileAccessToken = '', events = []) {
        this.checkMyState();
        const user = await this.requireAuthorizedUser(userId, profileAccessToken);
        return await this.readingListStore.recordDiscoveryEvents(user.id, events);
    }

    async updateSharedDiscoveryConfig(userId = '', profileAccessToken = '', patch = {}) {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);
        const discovery = await this.readingListStore.updateSharedDiscoveryConfig(patch || {});
        this.sharedDiscoveryConfig = _.cloneDeep(discovery);
        return {discovery};
    }

    getAdminIntegrationConfig() {
        const hasTelegramToken = !!String(this.config.telegramBotToken || '').trim();
        const hasSmtpPassword = !!String(this.config.smtpPass || '').trim();
        const effective=telegramTransport.effectiveConfig(this.config),proxy=telegramNetwork.normalizeProxyConfig(effective);
        const hasProxyPassword=!!proxy.telegramProxyPassword;

        return {
            telegramShareEnabled: !!this.config.telegramShareEnabled,
            telegramBotEnabled: this.config.telegramBotEnabled === true,
            telegramBotStatus: this.telegramBot?.status() || {state: 'disabled', enabled: false, error: '', username: '', lastPollAt: ''},
            telegramBotToken: hasTelegramToken ? '__KEEP__' : '',
            telegramBotTokenSet: hasTelegramToken,
            telegramIpFamily: effective.telegramIpFamily,
            ...proxy,
            telegramProxyPassword:hasProxyPassword ? '__KEEP__':'',
            telegramProxyPasswordSet:hasProxyPassword,
            telegramChatId: String(this.config.telegramChatId || ''),
            telegramCaptionTemplate: String(this.config.telegramCaptionTemplate || '${AUTHOR} - ${TITLE}'),
            emailShareEnabled: !!this.config.emailShareEnabled,
            smtpHost: String(this.config.smtpHost || ''),
            smtpPort: parseInt(this.config.smtpPort, 10) || 587,
            smtpSecure: !!this.config.smtpSecure,
            smtpUser: String(this.config.smtpUser || ''),
            smtpPass: hasSmtpPassword ? '__KEEP__' : '',
            smtpPassSet: hasSmtpPassword,
            emailFrom: String(this.config.emailFrom || ''),
            emailTo: String(this.config.emailTo || ''),
        };
    }

    getAdminOpdsConfig() {
        const opds = this.config.opds || {};
        const hasPassword = !!String(opds.password || '').trim();
        return {
            enabled: opds.enabled !== false,
            listAnnotations: opds.listAnnotations !== false,
            pageEntries: opds.pageEntries === true,
            listAnnotationsTimeoutMs: previewMetadata.listTimeoutMs(opds.listAnnotationsTimeoutMs),
            root: String(opds.root || '/opds'),
            user: String(opds.user || ''),
            password: hasPassword ? '__KEEP__' : '',
            passwordSet: hasPassword,
        };
    }

    addAdminEvent(level = 'info', category = 'system', message = '', details = {}) {
        if (this.config.adminEventLogEnabled === false)
            return null;

        const maxEvents = Math.max(1, Math.min(2000, parseInt(this.config.adminEventLogSize, 10) || 300));
        const event = {
            id: `${Date.now()}-${utils.randomHexString(6)}`,
            time: new Date().toISOString(),
            level: String(level || 'info'),
            category: String(category || 'system'),
            message: String(message || ''),
            details: details || {},
        };

        if (!Array.isArray(this.adminEvents)) this.adminEvents = [];
        this.adminEvents.push(event);
        if (this.adminEvents.length > maxEvents)
            this.adminEvents.splice(0, this.adminEvents.length - maxEvents);

        return event;
    }

    async cleanBrokenCoverCacheFiles(dir = '') {
        const result = {dir, removed: 0, checked: 0};
        if (!dir)
            return result;
        const native = await directoryDiagnostics.purgeBrokenCovers(dir);
        if (native)
            return {...result,...native};
        if (!await fs.pathExists(dir))
            return result;

        const allowed = new Set(['.png', '.jpg', '.gif']);
        const list = await fs.readdir(dir);
        for (const name of list) {
            const filePath = path.join(dir, name);
            let stat = null;
            try {
                stat = await fs.stat(filePath);
            } catch (e) {
                continue;
            }

            if (stat.isDirectory())
                continue;

            result.checked++;
            const broken = stat.size <= 0 || !allowed.has(path.extname(name).toLowerCase());
            if (!broken)
                continue;

            await fs.remove(filePath);
            result.removed++;
        }

        return result;
    }

    async buildAdminDashboardMetrics(index = null, dbConfig = null) {
        index = index || await this.getIndexStatus();
        dbConfig = dbConfig || (index.ready ? await this.dbConfig() : {});
        const coverDir = this.config.coverDir || `${this.config.publicFilesDir}/cover`;
        const [dbSize,bookSize,coverSize,tempSize] = await directoryDiagnostics.sizes([
            {path:`${this.config.dataDir}/db`},{path:this.config.bookDir},{path:coverDir},
            {path:this.config.tempDir,maxFiles:5000},
        ]);
        const bookCacheSize = this.effectiveBookCacheSize();
        const coverCacheSize = cleanDirMaxSize(this.config.coverCacheSize);
        const cacheCleanTargetRatio = this.cacheCleanTargetRatio();
        const uptime = process.uptime();
        const cpuUsage = process.cpuUsage();
        const cpuTotalMicros = cpuUsage.user + cpuUsage.system;
        const cpuTotalSeconds = cpuTotalMicros / 1000000;
        const cpuNow = Date.now();
        const previousCpuSnapshot = this.adminCpuSnapshot || null;
        const cpuElapsedSeconds = previousCpuSnapshot ? Math.max(0, (cpuNow - previousCpuSnapshot.at) / 1000) : 0;
        const cpuCurrentPercent = (previousCpuSnapshot && cpuElapsedSeconds > 0)
            ? ((cpuTotalMicros - previousCpuSnapshot.totalMicros) / 1000000 / cpuElapsedSeconds) * 100
            : null;

        this.adminCpuSnapshot = {
            at: cpuNow,
            totalMicros: cpuTotalMicros,
        };

        return {
            generatedAt: new Date().toISOString(),
            uptime,
            memory: process.memoryUsage(),
            cpu: {
                userSeconds: cpuUsage.user / 1000000,
                systemSeconds: cpuUsage.system / 1000000,
                totalSeconds: cpuTotalSeconds,
                currentPercent: cpuCurrentPercent,
                averagePercent: uptime > 0 ? (cpuTotalSeconds / uptime) * 100 : 0,
            },
            runtime: runtimeMetrics.getSnapshot(),
            discovery: await this.readingListStore.getDiscoveryMetrics(),
            activity: this.serverActivity?.snapshot((await this.readingListStore.getUsers()).users),
            index,
            stats: (dbConfig && dbConfig.stats) || (index && index.stats) || {},
            paths: {
                dataDir: this.config.dataDir,
                db: `${this.config.dataDir}/db`,
                bookCache: this.config.bookDir,
                coverCache: coverDir,
                tempDir: this.config.tempDir,
            },
            sizes: {
                db: dbSize,
                bookCache: bookSize,
                coverCache: coverSize,
                tempDir: tempSize,
            },
            limits: {
                maxFilesDirSize: this.config.maxFilesDirSize,
                bookCacheSize,
                bookCacheTargetSize: (bookCacheSize === null ? null : cleanDirTargetSize(bookCacheSize, null, cacheCleanTargetRatio)),
                coverCacheSize,
                coverCacheTargetSize: (coverCacheSize === null ? null : cleanDirTargetSize(coverCacheSize, null, cacheCleanTargetRatio)),
                cacheCleanInterval: this.config.cacheCleanInterval,
                cacheCleanSchedule: cleanDirSchedule(this.config) || '',
                cacheCleanNextRunAt: this.cacheCleanNextRunAt(),
                cacheCleanServerTimeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || '',
                cacheCleanTargetRatio,
            },
        };
    }

    async getAdminDashboardMetrics(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);
        return await this.buildAdminDashboardMetrics();
    }

    async getAdminDashboard(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);

        const index = await this.getIndexStatus();
        const dbConfig = (index.ready ? await this.dbConfig() : {});
        const metrics = await this.buildAdminDashboardMetrics(index, dbConfig);
        const sources = await Promise.all(getEnabledLibrarySources(this.config).map(async(source) => Object.assign({
            id: source.id || '',
            name: source.name || '',
            enabled: source.enabled !== false,
            inpx: source.inpx || source.inpxFile || '',
            libDir: source.libDir || '',
        }, await directoryDiagnostics.source(source))));
        const coverErrors = (this.config.adminEventLogEnabled === false ? [] : this.adminEvents.slice().reverse())
            .filter(event => {
                if (event.level !== 'error')
                    return false;

                const text = `${event.category || ''} ${event.message || ''}`.toLowerCase();
                return text.includes('cover') || text.includes('облож') || /\bimage\s+\S+:/i.test(text);
            })
            .slice(0, 8);
        const state = this.wState.get() || {};

        return Object.assign({}, metrics, {
            sources,
            covers: {
                dir: metrics.paths.coverCache,
                size: metrics.sizes.coverCache.size,
                files: metrics.sizes.coverCache.files,
                limit: metrics.limits.coverCacheSize,
                targetSize: metrics.limits.coverCacheTargetSize,
                latestErrors: coverErrors,
            },
            tasks: [
                {
                    id: 'index',
                    title: 'Индексация',
                    active: state.state === 'db_creating' || state.state === 'db_loading',
                    state: state.state,
                    message: state.jobMessage || state.serverMessage || '',
                    progress: state.progress || 0,
                    lastError: (this.adminEvents.slice().reverse().find(event => event.category === 'index' && event.level === 'error') || {}).message || '',
                    cancellable: false,
                },
                {
                    id: 'cache',
                    title: 'Чистка кэша',
                    active: false,
                    state: 'idle',
                    message: 'Ручная чистка выполняется синхронно',
                    progress: 0,
                    lastError: (this.adminEvents.slice().reverse().find(event => event.category === 'cache' && event.level === 'error') || {}).message || '',
                    cancellable: false,
                },
                {
                    id: 'delivery',
                    title: 'Конвертации и отправки',
                    active: false,
                    state: 'events',
                    message: 'Смотрите последние события отправки и конвертации ниже',
                    progress: 0,
                    lastError: (this.adminEvents.slice().reverse().find(event => ['delivery', 'conversion'].includes(event.category) && event.level === 'error') || {}).message || '',
                    cancellable: false,
                },
            ],
        });
    }

    getResourceBenchmark() {
        if (!this.resourceBenchmark) this.resourceBenchmark = new (require('./ResourceBenchmark').ResourceBenchmark)(this.config, {
            // Jemba applies limit after reading/mapping the selected rows. A
            // limit-only probe materializes the entire library. An ID lookup
            // bounds the work even if that ID was removed from the catalogue.
            probe:async() => {this.checkMyState(); await require('./CatalogueRows').byIds(this.db,1);},
        });
        this.resourceBenchmark.config = this.config;
        return this.resourceBenchmark;
    }

    async getAdminPerformance(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);
        let databaseCache;
        try {databaseCache = {...await this.db?.cacheStats?.(), available:!!this.db && this.db.available !== false};}
        catch (_) {databaseCache = {available:false, error:'Каталог недоступен. Перезапустите сервер для восстановления.',
            causeCode:this.db?.failure?.code, failedAt:this.db?.failure?.at};}
        return {...await this.getResourceBenchmark().snapshot(), databaseCache, processMemory:process.memoryUsage(), processCpu:process.cpuUsage(),
            memoryCaches:{queries:{bytes:this.dbSearcher?.memCache?.bytes || 0, entries:this.dbSearcher?.memCache?.size || 0},
                authors:{bytes:this.authorInfoCache?.bytes || 0, entries:this.authorInfoCache?.size || 0}}};
    }

    async setAdminResourceProfile(userId, profileAccessToken, profile, limits) {
        await this.requireAdmin(userId, profileAccessToken);
        if (profile !== null && (typeof profile !== 'string' || !profile))
            throw new Error('Выберите профиль сервера');
        return withFileTransaction(this.config.configFile, async() => {
            const policy = require('./ResourcePolicy');
            const patch = {resourceProfile:profile};
            if (limits !== undefined) {
                if (profile !== 'custom') throw new Error('Лимиты можно сохранить только для своего режима');
                patch.resourceCustomLimits = policy.validateCustomLimits(limits, resourceRuntime.settings.hardMax);
            }
            const settings = policy.resolve(process.env, undefined, profile, this.config.resourceProfileDefault,
                patch.resourceCustomLimits ?? this.config.resourceCustomLimits);
            await this.saveRuntimeConfigPatch(patch);
            resourceRuntime.configure(settings);
            imageRuntime.drain();
            reviewRuntime.drain();
            this.config.conversionConcurrency = settings.limits.conversions;
            bookConverter.configure(this.config);
            this.wakeBackgroundJobs();
            this.addAdminEvent('info', 'settings', 'Изменён профиль производительности', {profile: settings.requested});
            return {success: true};
        });
    }

    async startAdminBenchmark(userId = '', profileAccessToken = '', options = {}) {
        await this.requireAdmin(userId, profileAccessToken);
        this.checkMyState();
        if (this.db?.available === false) throw new Error('Каталог недоступен. Перезапустите сервер перед проверкой.');
        return await this.getResourceBenchmark().start(options);
    }

    async cancelAdminBenchmark(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);
        return this.getResourceBenchmark().cancel();
    }

    async getAdminEvents(userId = '', profileAccessToken = '', options = {}) {
        await this.requireAdmin(userId, profileAccessToken);

        const level = String(options.level || 'all').trim();
        const category = String(options.category || 'all').trim();
        const limit = Math.max(1, Math.min(200, parseInt(options.limit, 10) || 80));
        let events = (this.config.adminEventLogEnabled === false ? [] : this.adminEvents.slice().reverse());
        if (level !== 'all')
            events = events.filter(event => event.level === level);
        if (category !== 'all')
            events = events.filter(event => event.category === category);

        return {
            enabled: this.config.adminEventLogEnabled !== false,
            maxSize: Math.max(1, Math.min(2000, parseInt(this.config.adminEventLogSize, 10) || 300)),
            events: events.slice(0, limit),
        };
    }

    async addAdminTestEvent(userId = '', profileAccessToken = '', level = 'warn') {
        await this.requireAdmin(userId, profileAccessToken);

        const normalized = String(level || 'warn').toLowerCase() === 'error' ? 'error' : 'warn';
        log(normalized === 'error' ? LM_ERR : LM_WARN, `Admin event log test: ${normalized}`);
        return {success: true};
    }

    async updateAdminEventLog(userId = '', profileAccessToken = '', options = {}) {
        await this.requireAdmin(userId, profileAccessToken);

        const patch = {
            adminEventLogEnabled: options.enabled !== false,
            adminEventLogSize: Math.max(20, Math.min(2000, parseInt(options.maxSize, 10) || 300)),
        };
        await this.saveRuntimeConfigPatch(patch);
        if (this.adminEvents.length > patch.adminEventLogSize)
            this.adminEvents.splice(0, this.adminEvents.length - patch.adminEventLogSize);
        this.addAdminEvent('info', 'settings', patch.adminEventLogEnabled ? 'Журнал событий включен' : 'Журнал событий выключен');
        return {
            enabled: this.config.adminEventLogEnabled !== false,
            maxSize: patch.adminEventLogSize,
        };
    }

    normalizeAdminLibrarySources(sources = []) {
        return (Array.isArray(sources) ? sources : [])
            .map((source, index) => {
                const inpx = String(source.inpx || source.inpxFile || '').trim();
                const libDir = String(source.libDir || '').trim();
                const name = String(source.name || '').trim() || path.basename(inpx, path.extname(inpx)) || `Library ${index + 1}`;
                const idBase = String(source.id || name || `source-${index + 1}`)
                    .toLowerCase()
                    .replace(/[^a-z0-9_-]+/gi, '-')
                    .replace(/^-+|-+$/g, '')
                    .substring(0, 40) || `source-${index + 1}`;

                return {
                    id: idBase,
                    type: source.type === 'folder' ? 'folder' : 'inpx',
                    name,
                    inpx,
                    inpxFile: inpx,
                    libDir,
                    enabled: source.enabled !== false,
                };
            })
            .filter(source => source.inpx || source.libDir);
    }

    async updateAdminLibrarySources(userId = '', profileAccessToken = '', sources = []) {
        await this.requireAdmin(userId, profileAccessToken);

        const normalized = this.normalizeAdminLibrarySources(sources);
        if (!normalized.length)
            throw new Error('Нужно указать хотя бы один источник библиотеки');
        if (!normalized.some(source => source.enabled !== false))
            throw new Error('Должен быть включен хотя бы один источник библиотеки');

        this.config.librarySources = normalized;
        await this.saveRuntimeConfigPatch({librarySources: normalized});
        this.addAdminEvent('info', 'sources', `Обновлены источники библиотек: ${normalized.length}`);
        return {sources: normalized};
    }

    async diagnoseLibrarySource(userId = '', profileAccessToken = '', source = {}) {
        await this.requireAdmin(userId, profileAccessToken);
        return await directoryDiagnostics.source(source);
    }

    effectiveBookCacheSize() {
        const bookCacheSize = cleanDirMaxSize(this.config.bookCacheSize);
        if (bookCacheSize !== null)
            return bookCacheSize;

        return cleanDirMaxSize(this.config.maxFilesDirSize);
    }

    cacheCleanTargetRatio() {
        return cleanDirTargetRatio(this.config.cacheCleanTargetRatio);
    }

    cacheCleanNextScheduledDelay(now = new Date()) {
        try {
            return cleanDirNextScheduledDelay(this.config, now);
        } catch(e) {
            log(LM_ERR, `cacheCleanSchedule: ${e.message}`);
            return cleanDirNextAlignedDelay(this.config, now);
        }
    }

    cacheCleanNextRunAt(now = new Date()) {
        const delay = this.cacheCleanNextScheduledDelay(now);
        if (delay === null)
            return '';

        return new Date(now.getTime() + delay).toISOString();
    }

    cacheDirConfig(kind = 'all') {
        const normalizedKind = String(kind || 'all').trim().toLowerCase();
        const targetRatio = this.cacheCleanTargetRatio();
        const result = [];
        const bookMaxSize = this.effectiveBookCacheSize();
        if ((normalizedKind === 'all' || normalizedKind === 'book') && bookMaxSize !== null && bookMaxSize > 0) {
            result.push({
                id: 'book',
                title: 'Книжный кэш',
                dir: this.config.bookDir,
                maxSize: bookMaxSize,
                targetRatio,
            });
        }

        const coverMaxSize = cleanDirMaxSize(this.config.coverCacheSize);
        if ((normalizedKind === 'all' || normalizedKind === 'cover') && coverMaxSize !== null && coverMaxSize > 0) {
            result.push({
                id: 'cover',
                title: 'Кэш обложек',
                dir: this.config.coverDir || `${this.config.publicFilesDir}/cover`,
                maxSize: coverMaxSize,
                targetRatio,
            });
        }

        return result;
    }

    async runCacheClean(reason = 'manual', options = {}) {
        if (this.cacheCleanRunning)
            return {skipped: true, reason: 'already-running'};

        this.cacheCleanRunning = true;
        try {
            const result = [];
            for (const config of this.cacheDirConfig(options.kind || 'all')) {
                try {
                    result.push(await this.cleanDir(Object.assign({}, config, {
                        forceTarget: options.forceTarget === true,
                    })));
                } catch(e) {
                    log(LM_ERR, e.stack || e.message);
                    result.push({
                        id: config.id || '',
                        title: config.title || '',
                        dir: config.dir,
                        error: e.message,
                    });
                }
            }

            if (reason)
                this.addAdminEvent('info', 'cache', `Чистка кэша: ${reason}`, {result});

            return {cleaned: result};
        } finally {
            this.cacheCleanRunning = false;
        }
    }

    scheduleCacheClean(reason = 'deferred', delay = 10*60*1000) {
        const interval = cleanDirInterval(this.config);
        if (!interval || this.cacheCleanTimer)
            return;

        this.cacheCleanTimer = setTimeout(async() => {
            this.cacheCleanTimer = null;
            try {
                await this.runCacheClean(reason);
            } catch(e) {
                log(LM_ERR, e.stack || e.message);
            }
        }, Math.max(60*1000, delay));
    }

    async runAdminCacheClean(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);

        return await this.runCacheClean('ручной запуск', {
            kind: 'all',
            forceTarget: true,
        });
    }

    async runAdminCacheCleanKind(userId = '', profileAccessToken = '', kind = 'all') {
        await this.requireAdmin(userId, profileAccessToken);

        const normalizedKind = String(kind || 'all').trim().toLowerCase();
        if (!['all', 'book', 'cover'].includes(normalizedKind))
            throw new Error('Неизвестный кэш для очистки');

        return await this.runCacheClean('ручной запуск', {
            kind: normalizedKind,
            forceTarget: true,
        });
    }

    normalizeAdminCachePatch(patch = {}) {
        const normalized = {};
        const mb = 1024*1024;

        const sizeFromMb = (value, fallback) => {
            const mbValue = parseFloat(value);
            if (!Number.isFinite(mbValue))
                return fallback;

            return Math.round(Math.max(1, mbValue) * mb);
        };

        if (utils.hasProp(patch, 'bookCacheSizeMb')) {
            const current = this.effectiveBookCacheSize() || 2048*mb;
            normalized.bookCacheSize = sizeFromMb(patch.bookCacheSizeMb, current);
            normalized.maxFilesDirSize = normalized.bookCacheSize;
        }

        if (utils.hasProp(patch, 'coverCacheSizeMb')) {
            const current = cleanDirMaxSize(this.config.coverCacheSize) || 512*mb;
            normalized.coverCacheSize = sizeFromMb(patch.coverCacheSizeMb, current);
        }

        if (utils.hasProp(patch, 'cacheCleanIntervalMinutes')) {
            const minutes = parseFloat(patch.cacheCleanIntervalMinutes);
            if (Number.isFinite(minutes))
                normalized.cacheCleanInterval = Math.max(0, Math.round(minutes));
        }

        if (utils.hasProp(patch, 'cacheCleanSchedule')) {
            const schedule = String(patch.cacheCleanSchedule || '').trim();
            if (schedule)
                parseCleanDirCron(schedule);

            normalized.cacheCleanSchedule = schedule;
        }

        if (utils.hasProp(patch, 'cacheCleanTargetPercent')) {
            const percent = parseFloat(patch.cacheCleanTargetPercent);
            if (Number.isFinite(percent))
                normalized.cacheCleanTargetRatio = Math.max(0.1, Math.min(1, percent / 100));
        }

        return normalized;
    }

    async updateAdminCacheConfig(userId = '', profileAccessToken = '', patch = {}) {
        await this.requireAdmin(userId, profileAccessToken);

        const normalized = this.normalizeAdminCachePatch(patch || {});
        if (Object.keys(normalized).length)
            await this.saveRuntimeConfigPatch(normalized);

        this.addAdminEvent('info', 'settings', 'Обновлены настройки ротации кэша', normalized);
        return {
            cache: {
                bookCacheSize: this.effectiveBookCacheSize(),
                coverCacheSize: cleanDirMaxSize(this.config.coverCacheSize),
                cacheCleanInterval: this.config.cacheCleanInterval,
                cacheCleanSchedule: cleanDirSchedule(this.config) || '',
                cacheCleanNextRunAt: this.cacheCleanNextRunAt(),
                cacheCleanServerTimeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || '',
                cacheCleanTargetRatio: this.cacheCleanTargetRatio(),
            },
        };
    }

    async cleanBrokenCoverCache(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);

        const result = await this.cleanBrokenCoverCacheFiles(this.config.coverDir || `${this.config.publicFilesDir}/cover`);
        this.addAdminEvent('info', 'cover', `Очищены битые файлы обложек: ${result.removed}`, result);
        return result;
    }

    async rebuildCoverCacheForBook(userId = '', profileAccessToken = '', bookUid = '') {
        await this.requireAdmin(userId, profileAccessToken);
        this.checkMyState();

        const book = await this.getBookRecordByUid(bookUid);
        if (!book)
            throw new Error('Книга не найдена');

        const libid = parseInt(book.libid, 10);

        const sourceId = String(book.sourceId || '').trim();
        const cacheBase = bookAssets.coverCacheKey(book);
        const coverDir = this.config.coverDir || `${this.config.publicFilesDir}/cover`;
        this.coverCacheGeneration = (this.coverCacheGeneration || 0) + 1;
        const removed = [];
        const names = await fs.readdir(coverDir).catch(error => {if (error.code === 'ENOENT') return []; throw error;});
        for (const name of names.filter(name => ['.png', '.jpg', '.gif'].some(ext => name === `${cacheBase}${ext}`)
            || (name.startsWith(`${cacheBase}-abs-`) && /\.(png|jpg|gif)$/.test(name)))) {
            const filePath = path.join(coverDir, name);
            if (await fs.pathExists(filePath)) {
                await fs.remove(filePath);
                removed.push(filePath);
            }
        }

        const coverUrl = `${this.config.rootPathStatic || ''}/cover/by-uid?uid=${encodeURIComponent(bookUid)}`;
        this.addAdminEvent('info', 'cover', `Сброшен кэш обложки для ${book.title || bookUid}`, {bookUid, libid, sourceId, removed});
        return {
            success: true,
            bookUid,
            libid,
            sourceId,
            removed: removed.length,
            coverUrl,
        };
    }

    async startAdminReindex(userId = '', profileAccessToken = '') {
        await this.requireAdmin(userId, profileAccessToken);
        if (this.indexRefresh) return {started:true};
        this.checkMyState();

        this.addAdminEvent('warn', 'index', 'Запущено переиндексирование библиотеки');
        this.recreateDb();//no await
        return {started: true};
    }

    async saveRuntimeConfigPatch(patch = {}) {
        return withFileTransaction(this.config.configFile, async() => {
            const configManager = new ConfigManager();
            const previous = _.cloneDeep(this.config);
            const resumeRoutes = await require('./RustHttpServer').pauseDirectRoutes(this.config,patch);
            try {
                Object.assign(this.config, patch);
                configManager.config = this.config;
                await configManager.save();
            } catch (error) {
                for (const key of Object.keys(patch))
                    delete this.config[key];
                Object.assign(this.config, previous);
                configManager.config = this.config;
                throw error;
            } finally {
                await resumeRoutes?.();
            }
        });
    }

    normalizeIntegrationPatch(patch = {}) {
        const normalized = {};
        for(const field of telegramNetwork.proxyFields) {
            if(!utils.hasProp(patch,field) || field==='telegramProxyPassword' && patch[field]==='__KEEP__')continue;
            normalized[field]=patch[field];
        }
        if(telegramNetwork.proxyFields.some(field=>utils.hasProp(normalized,field))) {
            const proxy=telegramNetwork.normalizeProxyConfig({...this.config,...normalized});
            for(const field of telegramNetwork.proxyFields)if(utils.hasProp(normalized,field))normalized[field]=proxy[field];
        }

        if (utils.hasProp(patch, 'telegramShareEnabled'))
            normalized.telegramShareEnabled = !!patch.telegramShareEnabled;
        if (utils.hasProp(patch, 'telegramBotEnabled'))
            normalized.telegramBotEnabled = patch.telegramBotEnabled === true;
        if (utils.hasProp(patch, 'telegramIpFamily'))
            normalized.telegramIpFamily = telegramNetwork.normalizeIpFamily(patch.telegramIpFamily);
        if (utils.hasProp(patch, 'telegramBotToken')) {
            const token = String(patch.telegramBotToken || '').trim();
            if (token !== '__KEEP__')
                normalized.telegramBotToken = token;
        }
        if (utils.hasProp(patch, 'telegramChatId'))
            normalized.telegramChatId = String(patch.telegramChatId || '').trim();
        if (utils.hasProp(patch, 'telegramCaptionTemplate'))
            normalized.telegramCaptionTemplate = String(patch.telegramCaptionTemplate || '').trim() || '${AUTHOR} - ${TITLE}';

        if (utils.hasProp(patch, 'emailShareEnabled'))
            normalized.emailShareEnabled = !!patch.emailShareEnabled;
        if (utils.hasProp(patch, 'smtpHost'))
            normalized.smtpHost = String(patch.smtpHost || '').trim();
        if (utils.hasProp(patch, 'smtpPort'))
            normalized.smtpPort = Math.max(1, Math.min(parseInt(patch.smtpPort, 10) || 587, 65535));
        if (utils.hasProp(patch, 'smtpSecure'))
            normalized.smtpSecure = !!patch.smtpSecure;
        if (utils.hasProp(patch, 'smtpUser'))
            normalized.smtpUser = String(patch.smtpUser || '').trim();
        if (utils.hasProp(patch, 'smtpPass')) {
            const pass = String(patch.smtpPass || '');
            if (pass !== '__KEEP__')
                normalized.smtpPass = pass;
        }
        if (utils.hasProp(patch, 'emailFrom'))
            normalized.emailFrom = String(patch.emailFrom || '').trim();
        if (utils.hasProp(patch, 'emailTo'))
            normalized.emailTo = String(patch.emailTo || '').trim();

        return normalized;
    }

    normalizeAdminOpdsPatch(patch = {}) {
        const current = this.config.opds || {};
        const normalized = Object.assign({}, current);

        if (utils.hasProp(patch, 'enabled'))
            normalized.enabled = (patch.enabled !== false);
        Object.assign(normalized, opdsFlags(patch));
        if (utils.hasProp(patch, 'listAnnotationsTimeoutMs'))
            normalized.listAnnotationsTimeoutMs = previewMetadata.requireListTimeoutMs(patch.listAnnotationsTimeoutMs);
        if (utils.hasProp(patch, 'root')) {
            let root = String(patch.root || '/opds').trim() || '/opds';
            if (!root.startsWith('/'))
                root = `/${root}`;
            normalized.root = root.replace(/\/+$/g, '') || '/opds';
        }
        if (utils.hasProp(patch, 'user'))
            normalized.user = String(patch.user || '').trim();
        if (utils.hasProp(patch, 'password')) {
            const password = String(patch.password || '');
            if (password !== '__KEEP__')
                normalized.password = password;
        }

        if (normalized.password && !normalized.user)
            throw new Error('Для общего OPDS-пароля нужно указать логин');

        return normalized;
    }

    async updateAdminIntegrationConfig(userId = '', profileAccessToken = '', patch = {}) {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);

        const normalized = this.normalizeIntegrationPatch(patch || {});
        await this.saveRuntimeConfigPatch(normalized);
        this.getTelegramBot().configure();
        this.addAdminEvent('info', 'settings', 'Обновлены настройки отправки книг');

        return {integrations: this.getAdminIntegrationConfig()};
    }

    async updateAdminOpdsConfig(userId = '', profileAccessToken = '', patch = {}) {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);

        const opds = this.normalizeAdminOpdsPatch(patch || {});
        await this.saveRuntimeConfigPatch({opds});
        this.addAdminEvent('info', 'settings', 'Обновлены настройки общего OPDS');

        return {opds: this.getAdminOpdsConfig()};
    }

    async updateBookMetadata(userId = '', profileAccessToken = '', bookUid = '', patch = {}) {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);
        const override = await this.readingListStore.updateMetadataOverride(bookUid, patch);
        return {bookUid, override};
    }

    buildSmtpTransportOptions() {
        return {
            host: this.config.smtpHost,
            port: parseInt(this.config.smtpPort, 10) || 587,
            secure: !!this.config.smtpSecure,
            auth: (this.config.smtpUser ? {
                user: this.config.smtpUser,
                pass: this.config.smtpPass,
            } : undefined),
        };
    }

    async testAdminIntegrationConfig(userId = '', profileAccessToken = '', kind = '') {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);

        const normalizedKind = String(kind || '').trim().toLowerCase();
        if (normalizedKind === 'smtp') {
            if (!this.config.smtpHost)
                throw new Error('SMTP host не указан');

            const transporter = nodemailer.createTransport(this.buildSmtpTransportOptions());
            await transporter.verify();
            return {success: true, message: 'SMTP подключение проверено'};
        }

        if (normalizedKind === 'telegram') {
            if (!this.config.telegramBotToken)
                throw new Error('Telegram bot token не указан');

            let response,network;
            try {
                network=telegramTransport.requestOptions(this.config,{timeout:15000});
                response = await axios.get(`https://api.telegram.org/bot${this.config.telegramBotToken}/getMe`, {...network,timeout:15000});
            } catch(error) {throw telegramTransport.safeError(error,this.config,this.config.telegramBotToken);}
            finally {network?.httpsAgent?.destroy();}

            if (!response.data || response.data.ok !== true)
                throw new Error('Telegram API не принял токен');

            return {
                success: true,
                checked: 'token',
                username: String(response.data.result?.username || ''),
                message: `Токен Telegram проверен: ${((response.data.result || {}).username || (response.data.result || {}).first_name || 'ok')}`,
                telegramBotStatus: this.telegramBot?.status() || {state:'disabled',enabled:false,error:'',username:'',lastPollAt:''},
            };
        }

        throw new Error('Неизвестный тип проверки');
    }

    async exportAdminSettings(userId = '', profileAccessToken = '') {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);

        const data = _.cloneDeep(this.config);
        const opdsSettings = Object.assign({}, data.opds || {});
        opdsSettings.passwordSet = !!String(opdsSettings.password || '').trim();
        delete opdsSettings.password;
        delete data.adminPassword;
        delete data.webConfigParams;
        delete data.inpxFileHash;

        const result = {
            exportedAt: new Date().toISOString(),
            settings: _.pick(data, this.adminSettingsExportKeys()),
        };
        result.settings.opds = opdsSettings;
        return result;
    }

    adminSettingsExportKeys() {
        return [
            'libDir',
            'inpx',
            'librarySources',
            'inpxFilterFile',
            'extendedSearch',
            'bookReadLink',
            'loggingEnabled',
            'logServerStats',
            'logQueries',
            'loginRateLimitEnabled',
            'loginRateLimitWindowMs',
            'loginRateLimitMaxAttempts',
            'requireAuth',
            'allowAnonymousAccess',
            'proxyBindProfile',
            'authMode',
            'trustProxy',
            'proxyAuthHeader',
            'trustedProxyCidrs',
            'authExemptHealth',
            'metricsEnabled',
            'metricsPath',
            'metricsExemptAuth',
            'dbCacheSize',
            'dbCacheBudgetMb',
            'queryCacheMemMb',
            'queryCacheDiskMb',
            'maxFilesDirSize',
            'bookCacheSize',
            'coverCacheSize',
            'queryCacheEnabled',
            'queryCacheMemSize',
            'queryCacheDiskSize',
            'cacheCleanInterval',
            'cacheCleanTargetRatio',
            'adminEventLogEnabled',
            'adminEventLogSize',
            'inpxCheckInterval',
            'lowMemoryMode',
            'fullOptimization',
            'converterPaths',
            'fb2cngArgs',
            'server',
            'opds',
            'telegramShareEnabled',
            'telegramIpFamily',
            ...telegramNetwork.proxyFields.filter(field=>field!=='telegramProxyPassword'),
            'telegramChatId',
            'telegramCaptionTemplate',
            'emailShareEnabled',
            'smtpHost',
            'smtpPort',
            'smtpSecure',
            'smtpUser',
            'emailFrom',
            'emailTo',
            'discovery',
            'uiDefaults',
        ];
    }

    normalizeImportedAdminSettings(payload = {}) {
        require('./RequestLimits').checkImport(payload, this.config);
        const source = (payload && payload.settings && typeof payload.settings === 'object')
            ? payload.settings
            : payload;
        if (!source || typeof source !== 'object' || Array.isArray(source))
            throw new Error('Файл настроек имеет неверный формат');

        const patch = _.pick(_.cloneDeep(source), this.adminSettingsExportKeys());
        if (!Object.keys(patch).length)
            throw new Error('В файле не найдены настройки для восстановления');

        if (patch.opds && typeof patch.opds === 'object') {
            const currentOpds = this.config.opds || {};
            const opds = Object.assign({}, currentOpds, patch.opds, opdsFlags(patch.opds));
            if (utils.hasProp(patch.opds, 'listAnnotationsTimeoutMs'))
                opds.listAnnotationsTimeoutMs = previewMetadata.requireListTimeoutMs(patch.opds.listAnnotationsTimeoutMs);
            if (utils.hasProp(opds, 'passwordSet'))
                delete opds.passwordSet;
            if (!utils.hasProp(patch.opds, 'password'))
                opds.password = currentOpds.password || '';
            patch.opds = opds;
        }

        if (utils.hasProp(patch, 'librarySources') && !Array.isArray(patch.librarySources))
            throw new Error('librarySources должен быть массивом');
        if (utils.hasProp(patch, 'telegramIpFamily'))
            patch.telegramIpFamily = telegramNetwork.normalizeIpFamily(patch.telegramIpFamily);
        if(telegramNetwork.proxyFields.some(field=>utils.hasProp(patch,field))) {
            const proxy=telegramNetwork.normalizeProxyConfig({...this.config,...patch});
            for(const field of telegramNetwork.proxyFields)if(utils.hasProp(patch,field))patch[field]=proxy[field];
        }

        return patch;
    }

    async importAdminSettings(userId = '', profileAccessToken = '', payload = {}) {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);

        const patch = this.normalizeImportedAdminSettings(payload);
        await this.saveRuntimeConfigPatch(patch);
        this.addAdminEvent('info', 'settings', 'Восстановлены настройки администратора из файла');

        return {
            success: true,
            importedKeys: Object.keys(patch),
            settings: (await this.exportAdminSettings(userId, profileAccessToken)).settings,
        };
    }

    async createAdminBackup(userId = '', profileAccessToken = '') {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);
        return this.getBackupVault().create();
    }

    getBackupVault() {
        if (!this.backupVault) this.backupVault = new (require('./BackupVault'))(this);
        return this.backupVault;
    }

    async adminBackupVault(userId, token, operation, options = {}) {
        await this.requireAdmin(userId, token);
        const vault = this.getBackupVault();
        if (operation === 'status') return vault.status();
        if (operation === 'update') return vault.update(options);
        if (operation === 'delete') return vault.remove(options.name);
        if (operation === 'preview' || operation === 'restore') {
            return withFileTransaction(path.join(this.config.dataDir, '.backup-import-queue'), async() => {
                await this.requireAdmin(userId, token);
                const data = await vault.restoreSource(options.name, options.password);
                return this.importAdminBackup(userId, token, {...data, preview: operation === 'preview', fingerprint: options.fingerprint});
            });
        }
        throw new Error('Неизвестное действие с резервной копией');
    }

    async createAdminBackupSnapshot(userId = '', profileAccessToken = '') {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);
        return this.writeAdminBackupSnapshot();
    }

    async writeAdminBackupSnapshot(options = {}) {

        const backupDir = path.join(this.config.dataDir, 'backups');
        await fs.ensureDir(backupDir);

        const createdAt = new Date();
        const stamp = createdAt.toISOString().replace(/[:.]/g, '-');
        const fileName = `inpx-web-${options.scheduled ? 'auto-' : ''}backup-${stamp}-${utils.randomHexString(4)}.zip${options.encryption ? '.enc' : ''}`;
        const outFile = path.join(backupDir, fileName);
        const info = Buffer.from(JSON.stringify({
            app: this.config.name,
            version: this.config.version,
            createdAt: createdAt.toISOString(),
            note: 'Backup includes runtime config, secrets, user profiles, reading lists, reader progress and bookmarks. It does not include source book archives, generated search DB or caches.',
        }, null, 4));
        const files = [
            {name:'backup-info.json', data:info},
            {name:'config.json', path:this.config.configFile},
        ];
        // Portable backups embed image bytes; normal profile reads keep only URLs.
        await withFileTransaction(this.readingListStore.file, async() => {
            if (await fs.pathExists(this.readingListStore.file))
                files.push({name:'reading-lists.json', data:Buffer.from(JSON.stringify(await this.readingListStore.exportSnapshot(), null, 2))});
            const key = await fs.readFile(path.join(this.config.dataDir, 'secret.key')).catch(error => {
                if (error.code !== 'ENOENT') throw error;
                return null;
            });
            if (key) files.push({name:'secret.key', data:key});
        });
        for (const name of ['discovery-cache.json', 'backup-vault.json'])
            files.push({name, path:path.join(this.config.dataDir, name)});
        await require('./BackupArchive').write(outFile, files, createdAt, options.encryption);

        return {
            success: true,
            fileName,
            link: `${String(this.config.rootPathStatic || '').replace(/\/$/, '')}/admin-backups/${encodeURIComponent(fileName)}`,
            createdAt: createdAt.toISOString(),
        };
    }

    async importAdminBackup(userId = '', profileAccessToken = '', payload = {}) {
        await this.requireAdmin(userId, profileAccessToken);
        return withFileTransaction(path.join(this.config.dataDir, '.backup-import-queue'),
            () => this.importAdminBackupSnapshot(userId, profileAccessToken, payload));
    }

    async importAdminBackupSnapshot(userId = '', profileAccessToken = '', payload = {}) {
        this.checkMyState();
        await this.requireAdmin(userId, profileAccessToken);

        const transaction = require('./BackupTransaction');
        const {withFileTransactions} = require('./FilePersistence');
        const tempRoot = this.config.tempDir || os.tmpdir();
        await fs.ensureDir(tempRoot);
        const folder = await fs.mkdtemp(path.join(tempRoot, 'admin-restore-'));
        try {
            const archive = await require('./BackupArchive').read(payload, this.config, folder);
            return await withFileTransactions(Object.values(transaction.targets(this.config)), async() => {
                // Recheck after waiting for earlier writes or another restore.
                await this.requireAdmin(userId, profileAccessToken);
                const content = {};
                let runtimePatch = null;
                if (archive['config.json']) {
                    const sourceKey = archive['secret.key'];
                    if (sourceKey) {
                        await fs.writeFile(path.join(folder, 'secret.key'), sourceKey, {mode: 0o600});
                        content['secret.key'] = sourceKey;
                    } else {
                        const currentKey = path.join(this.config.dataDir, 'secret.key');
                        if (await fs.pathExists(currentKey))
                            await fs.copy(currentKey, path.join(folder, 'secret.key'));
                    }
                    const secretStore = new SecretStore({dataDir: folder});
                    const {config: decoded} = await secretStore.unprotectConfig(archive['config.json']);
                    this.normalizeImportedAdminSettings(decoded);
                    // Keep machine-local storage paths, including the recovery journal location.
                    runtimePatch = Object.assign(_.pick(decoded, ConfigManager.propsToSave), {
                        dataDir: this.config.dataDir, tempDir: this.config.tempDir, logDir: this.config.logDir,
                    });
                    const protectedConfig = await secretStore.protectConfig(runtimePatch);
                    if (await fs.pathExists(path.join(folder, 'secret.key')))
                        content['secret.key'] = await fs.readFile(path.join(folder, 'secret.key'));
                    content['config.json'] = JSON.stringify(protectedConfig, null, 4);
                }
                let normalized = null;
                if (archive['reading-lists.json']) {
                    normalized = this.readingListStore.normalizeData(archive['reading-lists.json']);
                    for (const user of normalized.users) delete user.profileTrustedDevices;
                }
                if (normalized || content['secret.key']) {
                    const users = (normalized || await this.readingListStore.load()).users;
                    const secrets = new SecretStore(content['secret.key'] ? {dataDir:folder} : this.config);
                    for (const user of users) {
                        if (user.profileTotp) await profileTotp.readSecret(secrets, user.id, user.profileTotp).catch(() => {
                            throw new Error('Секреты двухфакторной защиты не соответствуют ключу бэкапа');
                        });
                    }
                }
                if (normalized) {
                    const rebased = await this.readingListStore.rebaseReaderProgressGeneration(normalized);
                    content['reading-lists.json'] = JSON.stringify(rebased, null, 2);
                }
                if (archive['discovery-cache.json'])
                    content['discovery-cache.json'] = JSON.stringify(archive['discovery-cache.json'], null, 2);
                if (archive['backup-vault.json'])
                    content['backup-vault.json'] = JSON.stringify(archive['backup-vault.json'], null, 2);
                if (payload.preview === true) {
                    const lists = archive['reading-lists.json'] || {}, users = lists.users || [];
                    return {...archive[require('./BackupArchive').inspection], version: archive['backup-info.json'].version || '',
                        createdAt: archive['backup-info.json'].createdAt || '', users: users.length, lists: (lists.lists || []).length,
                        progress: users.reduce((n, user) => n + Object.keys(user.readerProgress || {}).length, 0),
                        bookmarks: users.reduce((n, user) => n + Object.values(user.readerBookmarks || {}).reduce((m, rows) => m + (Array.isArray(rows) ? rows.length : 0), 0), 0),
                        sources: (archive['config.json']?.librarySources || []).map(source => ({name: String(source.name || source.id || '').slice(0, 200)})),
                        restartRecommended: true};
                }
                const resumeRoutes = await require('./RustHttpServer').pauseDirectRoutes(this.config,runtimePatch);
                try {
                    await transaction.commit(this.config, content);
                    if (normalized) this.readingListStore.updateCachedProfileAuthPolicy(normalized.profileAuthPolicy, {invalidateSnapshot:true});
                    if (runtimePatch)
                        Object.assign(this.config, runtimePatch);
                } finally {
                    await resumeRoutes?.();
                }
                await this.clearProfileSessions();
                await this.profileTotpAttempts.clear();
                if (this.telegramBot) {this.telegramBot.signature = null; this.telegramBot.configure();}
                if (archive['discovery-cache.json']) {
                    this.discoveryCache = new Map();
                    this.discoveryDiskCache = archive['discovery-cache.json'];
                }
                const restored = Object.keys(content);
                this.addAdminEvent('warn', 'settings', 'Восстановлен полный бэкап: ' + restored.join(', '));
                return {
                    success: true, restored, restartRecommended: true,
                    message: 'Полный бэкап восстановлен. Перезапустите приложение для применения всех настроек. При смене библиотек выполните переиндексацию.',
                };
            });
        } finally {
            await fs.remove(folder);
        }
    }

    async relinkReaderBook(userId, bookUid, replacementBookUid, baseRevision) {
        this.checkMyState();
        if (await this.getBookRecordByUid(bookUid))
            throw new Error('Исходная книга доступна. Перенос не требуется');
        const replacement = await this.getBookRecordByUid(replacementBookUid);
        const ext = String(replacement?.ext || '').toLowerCase();
        if (!replacement || (ext !== 'fb2' && ext !== 'epub'))
            throw new Error('Выберите доступную книгу в формате FB2 или EPUB');
        return await this.readingListStore.relinkReaderBook(userId, bookUid, replacementBookUid, baseRevision, replacement);
    }

    async updateReaderProgress(userId = '', bookUid = '', patch = {}) {
        this.checkMyState();
        let nextPatch = patch || {};
        if (bookUid && (!nextPatch.bookTitle || !nextPatch.bookExt)) {
            const book = await this.getBookRecordByUid(bookUid).catch(() => null);
            if (book) {
                nextPatch = Object.assign(
                    this.readingListStore.bookMetaSnapshot(book),
                    nextPatch
                );
            }
        }
        const progress = await this.readingListStore.updateReaderProgress(userId, bookUid, nextPatch);
        return {progress};
    }

    async deleteReaderProgress(userId = '', bookUid = '', ifHidden) {
        this.checkMyState();
        return await this.readingListStore.deleteReaderProgress(userId, bookUid, ifHidden);
    }

    async clearReaderProgress(userId = '') {
        this.checkMyState();
        return await this.readingListStore.clearReaderProgress(userId);
    }

    async addReaderBookmark(userId = '', bookUid = '', bookmark = {}) {
        this.checkMyState();
        const bookmarks = await this.readingListStore.addReaderBookmark(userId, bookUid, bookmark);
        return {bookmarks};
    }

    async updateReaderBookmark(userId = '', bookUid = '', bookmarkId = '', bookmark = {}) {
        this.checkMyState();
        const bookmarks = await this.readingListStore.updateReaderBookmark(userId, bookUid, bookmarkId, bookmark);
        return {bookmarks};
    }

    async deleteReaderBookmark(userId = '', bookUid = '', bookmarkId = '') {
        this.checkMyState();
        const bookmarks = await this.readingListStore.deleteReaderBookmark(userId, bookUid, bookmarkId);
        return {bookmarks};
    }

    async getReadingLists(userId = '', bookUid = '', options = {}) {
        this.checkMyState();

        const lists = (await this.readingListStore.getLists(userId, options)).map(item => ({...item}));
        const {shelfIds, maxShelves} = await this.readingListStore.getOverviewShelfState(userId);
        for (const item of lists) {
            if (item.filters) item.books = await this.smartShelfEntries(userId, item);
        }
        return {
            overviewShelfIds: shelfIds,
            maxShelves,
            lists: lists
                .map((item) => this.readingListStore.listStats(item, bookUid))
                .sort((a, b) => a.name.localeCompare(b.name, 'ru')),
        };
    }

    async overviewShelvesUser(userId, token) {
        return this.personalLibraryUser(userId,token);
    }

    async setOverviewPinnedShelves(userId, token, shelfIds) {
        return withFileTransaction(this.readingListStore.file, async() => {
            const user = await this.overviewShelvesUser(userId, token);
            return this.readingListStore.setOverviewShelfIds(user.id, shelfIds);
        });
    }

    async getOverviewPinnedShelves(userId, token) {
        const user = await this.overviewShelvesUser(userId, token);
        this.checkMyState();
        const db = this.db, searcher = this.dbSearcher, generation = this.libraryAssetGeneration;
        const state = await this.readingListStore.getOverviewShelfState(user.id, true);
        this.checkLibraryAssetState(generation, db);
        const {shelfIds, pinned, maxShelves, candidateLimit, read, progressFor, overrideFor} = state;
        if (!pinned.length) {
            await this.overviewShelvesUser(user.id, token);
            this.checkLibraryAssetState(generation, db);
            return {shelfIds, maxShelves, shelves:[]};
        }

        const limit = 8;
        const uids = [...new Set(pinned.flatMap(item => item.bookUids))];
        const byUid = new Map();
        const shelves = [];
        const smartShelf = require('./SmartShelf');

        for (let offset = 0; offset < uids.length; offset += candidateLimit) {
            this.checkLibraryAssetState(generation, db);
            const batch = uids.slice(offset, offset + candidateLimit);
            const books = db.booksByUids ? await db.booksByUids(batch)
                : await db.select({table:'book',where:`@@hash('_uid', ${db.esc(batch)})`});
            for (const book of books) if (!book.del) byUid.set(book._uid, book);
        }
        for (const item of pinned) {
            this.checkLibraryAssetState(generation, db);
            let books;
            if (item.filters) {
                const query = smartShelf.query(item.filters);
                // Keep the Overview preview bounded when many matches are already read.
                const {found} = await searcher.bookSearch({...query, limit:query.unreadOnly ? candidateLimit : limit});
                books = found.filter(book => !query.unreadOnly || !read.has(book._uid)).slice(0, limit);
            } else {
                books = item.bookUids.map(uid => byUid.get(uid)).filter(Boolean).slice(0, limit);
            }
            shelves.push({id:item.id, title:item.name, smart:!!item.filters,
                books:books.map(book => ({...book, _readerProgress:progressFor(book._uid)}))});
        }
        for (const {books} of shelves) for (const book of books) {
            const uid = this.metadataBookUid(book);
            this.applyMetadataOverrideToBook(book, {[uid]:overrideFor(uid)});
        }
        const current = await this.readingListStore.getOverviewShelfState(user.id);
        await this.overviewShelvesUser(user.id, token);
        this.checkLibraryAssetState(generation, db);
        if (current.shelfIds.length !== shelfIds.length || current.shelfIds.some((id, index) => id !== shelfIds[index]))
            throw Object.assign(new Error('Закреплённые полки изменились. Повторите запрос.'), {code:'INPX_LIBRARY_CHANGED'});
        return {shelfIds, maxShelves, shelves};
    }

    async getReadingList(userId = '', listId, options = {}) {
        this.checkMyState();

        const item = await this.readingListStore.getList(userId, listId, options);
        if (!item)
            throw new Error('Список не найден');

        const listEntries = item.filters ? await this.smartShelfEntries(userId, item) : this.readingListStore.normalizeEntries(item.books);
        const {user} = await this.readingListStore.resolveUser(userId);
        const progressByBook = user.readerProgress || {};
        const books = [];
        for (let offset = 0; offset < listEntries.length; offset += 500) {
            const chunk = listEntries.slice(offset, offset + 500);
            const uids = chunk.map(entry => entry.bookUid);
            const rows = this.db.booksByUids ? await this.db.booksByUids(uids)
                : await this.db.select({table:'book',where:`@@hash('_uid', ${this.db.esc(uids)})`});
            const byUid = new Map(rows.map(book => [book._uid, book]));
            for (const entry of chunk) {
                const progress = progressByBook[entry.bookUid];
                const preview = visibleProgress(progress) ? {percent:progress.percent, started:!!progress.updatedAt} : null;
                const found = byUid.get(entry.bookUid);
                if (found) {
                    found._readingListRead = !!entry.read;
                    found._readerProgress = preview;
                    books.push(found);
                } else {
                    const savedTitle = String(entry.bookTitle || progress?.bookTitle || '').trim();
                    const savedAuthor = String(entry.bookAuthor || progress?.bookAuthor || '').trim();
                    const savedSeries = String(entry.bookSeries || progress?.bookSeries || '').trim();
                    const savedExt = String(entry.bookExt || progress?.bookExt || '').trim();
                    books.push({
                        _uid: entry.bookUid,
                        title: savedTitle || 'Книга недоступна',
                        author: savedAuthor,
                        series: savedSeries,
                        ext: savedExt,
                        unavailable: true,
                        _readingListRead: !!entry.read,
                        _readerProgress: preview,
                        ...(progress ? {
                            ...(preview ? {percent: Number(preview.percent) || 0} : {}),
                            revision: Number(progress.revision) || 0,
                            hidden: !preview,
                            textSnippet: String(progress.textSnippet || '').trim().slice(0, 240),
                        } : {}),
                    });
                }
            }
        }

        this.sortReadingListBooks(books, listEntries.map((entry) => entry.bookUid));

        return {
            list: {
                id: item.id,
                userId: item.userId,
                name: item.name,
                visibility: item.visibility,
                filters: item.filters || null,
                opds: require('./opds/ShelfOptions').normalize(item.opds),
                createdAt: item.createdAt,
                updatedAt: item.updatedAt,
                bookCount: listEntries.length,
                readCount: this.readingListStore.countRead(listEntries),
            },
            books,
        };
    }

    async smartShelfEntries(userId, item) {
        const filters = require('./SmartShelf').normalize(item.filters);
        const {user} = await this.readingListStore.resolveUser(userId);
        const lists = await this.readingListStore.getLists(userId);
        const read = this.getPersonalReadBookSet(user, lists);
        const ids = await this.dbSearcher.bookSearchIds(require('./SmartShelf').query(filters));
        const entries = [];
        for (let offset = 0; offset < ids.length; offset += 1000) {
            const page = Array.from(ids.slice(offset, offset + 1000));
            const rows = this.db.booksByIds ? await this.db.booksByIds(page,['_uid'])
                : await this.db.select({table:'book',where:`@@id(${this.db.esc(page)})`,map:'(row) => ({_uid: row._uid})'});
            for (const book of rows) {
                if (!filters.unreadOnly || !read.has(book._uid)) entries.push({bookUid: book._uid, read: read.has(book._uid)});
            }
        }
        return entries;
    }

    async createReadingList(userId = '', name, visibility = 'private', filters = null) {
        this.checkMyState();

        const item = await this.readingListStore.createList(userId, name, visibility, filters);
        return {
            list: this.readingListStore.listStats(item),
        };
    }

    async renameReadingList(userId = '', listId, name) {
        this.checkMyState();

        const item = await this.readingListStore.renameList(userId, listId, name);
        return {list: this.readingListStore.listStats(item)};
    }

    async setReadingListVisibility(userId = '', listId, visibility, opds) {
        this.checkMyState();
        const item = await this.readingListStore.setListVisibility(userId, listId, visibility, opds);
        return {list: this.readingListStore.listStats(item)};
    }

    async deleteReadingList(userId = '', listId) {
        this.checkMyState();
        return await this.readingListStore.deleteList(userId, listId);
    }

    async exportReadingLists(userId = '') {
        this.checkMyState();
        return await this.readingListStore.exportData(userId);
    }

    async importReadingLists(userId = '', data) {
        this.checkMyState();
        return await this.readingListStore.importData(userId, data);
    }

    async updateReadingListBook(userId = '', listId, bookUid, enabled) {
        this.checkMyState();

        let book = null;
        if (enabled) {
            book = await this.getBookRecordByUid(bookUid);
            if (!book)
                throw new Error('404 Файл не найден');
        }

        const item = await this.readingListStore.setBookMembership(userId, listId, bookUid, enabled, book);
        return {
            list: this.readingListStore.listStats(item),
            bookUid,
            enabled: !!enabled,
        };
    }

    async setReadingListBookRead(userId = '', listId, bookUid, read) {
        this.checkMyState();

        const book = await this.getBookRecordByUid(bookUid);
        if (!book)
            throw new Error('404 Файл не найден');

        let item = await this.readingListStore.setBookRead(userId, listId, bookUid, read);
        if (item.filters) item = {...item, books: await this.smartShelfEntries(userId, item)};
        return {
            list: this.readingListStore.listStats(item, bookUid),
            bookUid,
            read: !!read,
        };
    }

    async markReaderBooksRead(userId = '', bookUids = [], read = true, options = {}) {
        this.checkMyState();

        const normalized = Array.from(new Set((Array.isArray(bookUids) ? bookUids : [bookUids])
            .map((bookUid) => String(bookUid || '').trim())
            .filter(Boolean)));
        if (!normalized.length)
            throw new Error('bookUids is empty');

        for (const bookUid of normalized) {
            const book = await this.getBookRecordByUid(bookUid);
            if (!book)
                throw new Error('404 Файл не найден');
        }

        return await this.readingListStore.setBooksRead(userId, normalized, read, options);
    }

    async markSeriesRead(userId = '', series = '', read = true, restriction = null) {
        this.checkMyState();

        const seriesName = String(series || '').trim();
        if (!seriesName)
            throw new Error('series is empty');

        const result = await this.getSeriesBookList(seriesName, {del:'0'}, restriction);
        const bookUids = (result.books || []).map((book) => book._uid).filter(Boolean);
        const markResult = await this.readingListStore.setBooksRead(userId, bookUids, read);

        return Object.assign({}, markResult, {
            series: seriesName,
        });
    }

    async addSeriesToReadingList(userId = '', listId, series, restriction = null) {
        this.checkMyState();

        const seriesName = String(series || '').trim();
        if (!seriesName)
            throw new Error('series is empty');

        const result = await this.getSeriesBookList(seriesName, {del:'0'}, restriction);
        const bookUids = (result.books || []).map((book) => book._uid).filter(Boolean);
        const added = await this.readingListStore.addBooks(userId, listId, bookUids);

        return {
            list: this.readingListStore.listStats(added.item),
            series: seriesName,
            addedBooks: added.added,
        };
    }

    async resolveBookInput(libFolder, libFile, sourceLibDir = '') {
        const name = relativeName(libFile);
        const folderName = relativeName(libFolder);
        const libDir = path.resolve(sourceLibDir || this.config.libDir);
        const root = await fs.realpath(libDir);
        const candidate = await this.resolveLibraryArchivePath(path.join(libDir, folderName), libDir, root);
        const folder = await realPathWithin(root, candidate);
        const folderStat = await fs.stat(folder);
        if (folderStat.isDirectory()) {
            const fullPath = path.join(folder, name);
            const resolved = name && await this.resolveExistingPath(fullPath, root);
            if (!resolved) throw new Error(`file not found: ${fullPath}`);
            if (!(await fs.stat(resolved)).isFile()) throw new Error('Недопустимый тип файла книги');
            return {source:resolved,name:null};
        }
        if (!folderStat.isFile()) throw new Error('Недопустимый тип архива книги');
        return {source:folder,name:name || null};
    }

    async extractBook(libFolder, libFile, sourceLibDir = '', {maxOutputBytes = 0, prefixBytes = 0, signal, timeoutMs} = {}) {
        if (prefixBytes && (!Number.isSafeInteger(prefixBytes) || prefixBytes < 1)) throw new Error('Invalid book prefix limit');
        if (prefixBytes && maxOutputBytes && prefixBytes > maxOutputBytes) throw new Error('Book prefix exceeds maxOutputBytes');
        const outFile = `${this.config.tempDir}/${utils.randomHexString(30)}`;
        const nativeOptions = {maxOutputBytes,prefixBytes,signal,timeoutMs};
        const copy = async file => {
            if (await RustBookArchive.extract(file,null,outFile,nativeOptions)) return;
            if (prefixBytes) {
                const {pipeline}=require('stream/promises');
                try {await pipeline(fs.createReadStream(file,{start:0,end:prefixBytes-1,signal}),fs.createWriteStream(outFile),{signal});}
                catch(error){await fs.remove(outFile);throw error;}
                return;
            }
            if (!maxOutputBytes) return await fs.copy(file, outFile);
            const {pipeline} = require('stream/promises'), {Transform} = require('stream');
            let bytes = 0;
            try {
                await pipeline(fs.createReadStream(file), new Transform({transform(chunk, encoding, callback) {
                    bytes += chunk.length;
                    callback(bytes > maxOutputBytes ? Object.assign(new Error('Превышен размер файла превью'), {code:'INPX_RESOURCE_OUTPUT_LIMIT'}) : null, chunk);
                }}), fs.createWriteStream(outFile), ...(signal ? [{signal}]:[]));
            } catch (error) {await fs.remove(outFile); throw error;}
        };

        const {source:folder,name} = await this.resolveBookInput(libFolder,libFile,sourceLibDir);
        if (!name) {
            await copy(folder);
            return outFile;
        } else {// файл в zip-архиве
            if (await RustBookArchive.extract(folder,name,outFile,nativeOptions)) return outFile;
            const zipReader = new ZipReader({resourceMaxOutputBytes:maxOutputBytes || (prefixBytes ? 32*1024**2:0),
                ...(prefixBytes || signal || timeoutMs ? {resourceSignal:signal,converterPaths:this.config.converterPaths,resourceTimeoutMs:timeoutMs}:{})});
            await zipReader.open(folder, false);

            try {
                const extract = async(entryFilePath) => {
                    try {
                        await fs.remove(outFile);
                        if (prefixBytes) await fs.writeFile(outFile,await zipReader.extractPrefixToBuf(entryFilePath,prefixBytes));
                        else if (maxOutputBytes) await fs.writeFile(outFile, await zipReader.extractToBuf(entryFilePath));
                        else await zipReader.extractToFile(entryFilePath, outFile);
                    } catch(e) {
                        await fs.remove(outFile);
                        if (signal?.aborted || (maxOutputBytes || prefixBytes) && isResourceError(e)) throw e;
                    }
                };

                await extract(libFile);

                if (!await fs.pathExists(outFile)) {//не удалось найти в архиве, попробуем имя файла в кодировке cp866
                    await extract(iconv.encode(libFile, 'cp866').toString());
                }

                if (!await fs.pathExists(outFile))
                    throw new Error(`file not found in archive: ${libFile}`);

                return outFile;
            } finally {
                await zipReader.close();
            }
        }
    }

    async resolveLibraryArchivePath(folder = '', libDir = '', root = null) {
        libDir = path.resolve(libDir);
        const relativeFolder = relativeToRoot(libDir, path.resolve(folder));
        root = root || await fs.realpath(libDir);
        const candidates = [folder];
        const ext = path.extname(folder).toLowerCase();
        if (ext === '.zip')
            candidates.push(`${folder.substring(0, folder.length - 4)}.7z`);
        else if (ext === '.7z')
            candidates.push(`${folder.substring(0, folder.length - 3)}.zip`);

        for (const candidate of candidates) {
            const resolved = await this.resolveExistingPath(candidate, root);
            if (resolved)
                return resolved;
        }

        const baseName = path.basename(folder);
        const directRoots = [
            libDir,
            `${libDir}/fb2`,
            `${libDir}/books`,
            `${libDir}/archives`,
        ].filter(Boolean);

        for (const directory of directRoots) {
            for (const name of Array.from(new Set([relativeFolder, baseName]))) {
                const resolved = await this.resolveArchiveNameInDir(directory, name, root);
                if (resolved)
                    return resolved;
            }
        }

        const scanned = new Set(directRoots.map(item => path.resolve(item)));
        try {
            if (libDir && await fs.pathExists(libDir)) {
                const entries = await fs.readdir(libDir, {withFileTypes: true});
                for (const entry of entries) {
                    if (!entry.isDirectory())
                        continue;

                    const dir = path.join(libDir, entry.name);
                    const key = path.resolve(dir);
                    if (scanned.has(key))
                        continue;

                    scanned.add(key);
                    const resolved = await this.resolveArchiveNameInDir(dir, baseName, root);
                    if (resolved)
                        return resolved;
                }
            }
        } catch(e) {
            if (e.code === 'INPX_LIBRARY_PATH') throw e;
            // keep the original missing archive error
        }

        // Keep the unresolved path for sidecar lookup even if the book
        // archive is missing. Callers that open it check that it exists.
        return path.join(root, relativeFolder);
    }

    async resolveArchiveNameInDir(dir = '', name = '', root) {
        const candidate = path.join(dir, name);
        const candidates = [candidate];
        const ext = path.extname(candidate).toLowerCase();
        if (ext === '.zip')
            candidates.push(`${candidate.substring(0, candidate.length - 4)}.7z`);
        else if (ext === '.7z')
            candidates.push(`${candidate.substring(0, candidate.length - 3)}.zip`);

        for (const item of candidates) {
            const resolved = await this.resolveExistingPath(item, root);
            if (resolved)
                return resolved;
        }

        return '';
    }

    async resolveExistingPath(filePath = '', root) {
        if (!filePath)
            return '';
        if (await fs.pathExists(filePath))
            return root ? realPathWithin(root, filePath) : filePath;

        const dir = path.dirname(filePath);
        const baseName = path.basename(filePath).toLowerCase();
        if (!dir || !baseName)
            return '';

        try {
            const realDir = root ? await realPathWithin(root, dir) : dir;
            const entries = await this.readLibraryDirCached(realDir);
            const match = entries.find(item => item.toLowerCase() === baseName);
            if (!match) return '';
            const found = path.join(realDir, match);
            return root ? await realPathWithin(root, found) : found;
        } catch(e) {
            if (e.code === 'INPX_LIBRARY_PATH') throw e;
            return '';
        }
    }

    async resolveLibraryAssetDir(subDir = '', sourceLibDir = '') {
        const normalizedSubDir = String(subDir || '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
        const libDir = String(sourceLibDir || this.config.libDir || '').replace(/\\/g, '/').replace(/\/+$/g, '');
        const candidates = [
            `${libDir}/${normalizedSubDir}`,
            `${path.dirname(libDir)}/${normalizedSubDir}`,
        ];

        for (const dir of Array.from(new Set(candidates))) {
            if (await fs.pathExists(dir))
                return dir;
        }

        return candidates[0];
    }

    async resolveLibraryAssetDirs(subDir = '', sourceLibDir = '') {
        const normalizedSubDir = String(subDir || '').replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
        const libDir = String(sourceLibDir || this.config.libDir || '').replace(/\\/g, '/').replace(/\/+$/g, '');
        const candidates = [
            `${libDir}/${normalizedSubDir}`,
            `${path.dirname(libDir)}/${normalizedSubDir}`,
        ].filter(item => item && !item.startsWith('./'));

        const result = [];
        const seen = new Set();
        for (const dir of candidates) {
            const key = path.resolve(dir).toLowerCase();
            if (seen.has(key))
                continue;

            seen.add(key);
            if (await fs.pathExists(dir))
                result.push(dir);
        }

        return result;
    }

    libraryToolDirs(sourceLibDir = '') {
        const libDir = String(sourceLibDir || this.config.libDir || '').replace(/\\/g, '/').replace(/\/+$/g, '');
        return Array.from(new Set([
            `${libDir}/bin`,
            `${path.dirname(libDir)}/bin`,
        ]));
    }

    async ensureFblibraryArchives(subDir, sourceLibDir = '') {
        if (!this.fblibraryArchives)
            this.fblibraryArchives = {};

        const libDir = sourceLibDir || this.config.libDir;
        const cacheKey = `${libDir}::${subDir}`;

        if (!this.fblibraryArchives[cacheKey] || !this.fblibraryArchives[cacheKey].length) {
            const result = [];
            const dir = await this.resolveLibraryAssetDir(subDir, libDir);

            if (await fs.pathExists(dir)) {
                const files = await fs.readdir(dir);
                for (const file of files) {
                    const match = file.match(/(\d{4,})-(\d{4,})\.(zip|7z)$/i);
                    if (!match)
                        continue;

                    result.push({
                        file: `${dir}/${file}`,
                        from: parseInt(match[1], 10),
                        to: parseInt(match[2], 10),
                    });
                }
            }

            result.sort((a, b) => a.from - b.from);
            this.fblibraryArchives[cacheKey] = result;
        }
    }

    async getFblibraryArchive(subDir, libid, sourceLibDir = '') {
        return (await this.getFblibraryArchives(subDir, libid, sourceLibDir))[0];
    }

    async getFblibraryArchives(subDir, libid, sourceLibDir = '') {
        const libDir = sourceLibDir || this.config.libDir;
        const cacheKey = `${libDir}::${subDir}`;
        await this.ensureFblibraryArchives(subDir, libDir);

        return this.fblibraryArchives[cacheKey]
            .filter(item => libid >= item.from && libid <= item.to)
            .sort((a, b) => {
                const aspan = a.to - a.from;
                const bspan = b.to - b.from;
                if (aspan !== bspan)
                    return aspan - bspan;

                return a.from - b.from;
            });
    }

    //Работа, которую ждёт пользователь (карточка, чтение, скачивание). Пока она идёт,
    //фоновые задачи не начинают новых чтений библиотеки: сетевой диск выполняет
    //параллельные чтения по очереди, и 100 обложек списка задерживают карточку на секунды
    async runForeground(fn) {
        if (resourceRuntime.isBackground())
            return await fn();

        this.foregroundJobs = (this.foregroundJobs || 0) + 1;
        try {
            return await fn();
        } finally {
            this.foregroundJobs--;
            this.wakeBackgroundJobs();
        }
    }

    //Чтения библиотеки для фона (обложки списка, фоновая подготовка книг), не больше
    //лимита фоновых задач профиля. isCancelled: результат больше не нужен (браузер закрыл запрос)
    async runBackground(fn, isCancelled = () => false, signal) {
        const cancelled = () => signal?.aborted || isCancelled();
        if (cancelled())
            return null;
        const deadline = Date.now() + resourceRuntime.settings.taskTimeoutMs;
        while (this.foregroundJobs || (this.backgroundJobs || 0) >= resourceRuntime.settings.limits.background) {
            if (!await this.waitBackgroundTurn(signal, deadline) || cancelled())
                return null;
        }

        this.backgroundJobs = (this.backgroundJobs || 0) + 1;
        try {
            return await resourceRuntime.withBackground(fn);
        } finally {
            this.backgroundJobs--;
            this.wakeBackgroundJobs();
        }
    }

    waitBackgroundTurn(signal, deadline = Date.now() + resourceRuntime.settings.taskTimeoutMs) {
        if (!this.backgroundWaiters)
            this.backgroundWaiters = [];
        if (signal?.aborted) return Promise.resolve(false);
        if (this.backgroundWaiters.length >= 256)
            return Promise.reject(Object.assign(new Error('Очередь обложек заполнена. Повторите позже.'), {code:'INPX_RESOURCE_IO_QUEUE_FULL'}));
        return new Promise((resolve, reject) => {
            const entry = {};
            const remove = () => {
                const index = this.backgroundWaiters.indexOf(entry);
                if (index < 0) return false;
                this.backgroundWaiters.splice(index, 1);
                clearTimeout(entry.timer); signal?.removeEventListener('abort', entry.abort);
                return true;
            };
            entry.finish = value => {if (remove()) resolve(value);};
            entry.abort = () => entry.finish(false);
            entry.timer = setTimeout(() => {
                if (remove()) reject(Object.assign(new Error('Истекло время ожидания обложки.'), {code:'INPX_RESOURCE_IO_QUEUE_TIMEOUT'}));
            }, Math.max(1, deadline - Date.now()));
            this.backgroundWaiters.push(entry);
            signal?.addEventListener('abort', entry.abort, {once:true});
        });
    }

    wakeBackgroundJobs() {
        for (const entry of [...(this.backgroundWaiters || [])])
            entry.finish(true);
    }

    async getFblibraryImages(libid, sourceLibDir = '', libFolder = '') {
        const archives = libFolder ? await this.getBookAssetArchives('images', libFolder, sourceLibDir)
            : await this.getFblibraryArchives('images', libid, sourceLibDir);
        for (const archive of archives) {
            const zipReader = new ZipReader();
            await zipReader.open(archive.file);

            try {
                const prefix = `${libid}/`;
                const entryNames = Object.values(zipReader.entries)
                    .map(entry => Object.assign({}, entry, {name: entry.name.replace(/\\/g, '/')}))
                    .filter(entry => !entry.isDirectory && entry.name.startsWith(prefix))
                    .map(entry => entry.name)
                    .sort((a, b) => {
                        const ai = parseInt(a.substring(prefix.length), 10);
                        const bi = parseInt(b.substring(prefix.length), 10);
                        return ai - bi;
                    });

                // Include archive extraction in the shared image budget: a 7z
                // sidecar starts an external extractor for each illustration.
                const images = await imageRuntime.map(entryNames, async(entryName) => {
                    const id = entryName.substring(prefix.length);
                    if (!id)
                        return null;

                    try {
                        const data = await zipReader.extractToBuf(entryName);
                        return Object.assign({id}, await imageUtils.normalizeForFb2(data, this.config.tempDir, this.libraryToolDirs(sourceLibDir), this.config.converterPaths));
                    } catch(e) {
                        if (isResourceError(e)) throw e;
                        log(LM_ERR, `image ${entryName}: ${e.message}`);
                        return null;
                    }
                });

                const result = images.filter(Boolean);
                if (result.length)
                    return result;
            } finally {
                await zipReader.close();
            }
        }

        return [];
    }

    async getFblibraryCover(libid, sourceLibDir = '', libFolder = '') {
        const archives = libFolder ? await this.getBookAssetArchives('covers', libFolder, sourceLibDir)
            : await this.getFblibraryArchives('covers', libid, sourceLibDir);
        for (const archive of archives) {
            const zipReader = new ZipReader();
            await zipReader.open(archive.file, false);

            try {
                const data = await zipReader.extractToBuf(String(libid));
                return Object.assign({id: '0'}, await imageUtils.normalizeForFb2(data, this.config.tempDir, this.libraryToolDirs(sourceLibDir), this.config.converterPaths));
            } catch(e) {
                if (externalTools.isMissingToolError(e))
                    throw e;
                // try next matching archive
            } finally {
                await zipReader.close();
            }
        }

        return null;
    }

    async getBookAssetArchives(subDir, libFolder, sourceLibDir = '') {
        const libDir = sourceLibDir || this.config.libDir;
        const bookArchive = await this.resolveLibraryArchivePath(path.join(libDir, relativeName(libFolder)), libDir);
        const baseName = path.basename(bookArchive, path.extname(bookArchive));
        const dirs = Array.from(new Set([
            path.join(path.dirname(bookArchive), subDir),
            ...await this.resolveLibraryAssetDirs(subDir, libDir),
        ]));
        const exact = [];
        for (const dir of dirs) {
            for (const name of await this.readLibraryDirCached(dir)) {
                if (['.zip', '.7z'].includes(path.extname(name).toLowerCase())
                    && path.basename(name, path.extname(name)).toLowerCase() === baseName.toLowerCase())
                    exact.push({file: path.join(dir, name)});
            }
        }
        return exact
            .filter((archive, index, all) => all.findIndex(item => item.file === archive.file) === index);
    }

    async getBookCover(book) {
        const fileId = path.basename(String(book.file || ''), path.extname(String(book.file || '')));
        const cover = book.folder ? await this.getFblibraryCover(fileId, book.sourceLibDir, book.folder) : null;
        if (cover || String(book.ext).toLowerCase() !== 'fb2')
            return cover;

        // Embedded covers must come from this book, never another archive
        // that happens to contain the same numeric filename.
        const file = await this.extractBook(book.folder, `${book.file}.${book.ext}`, book.sourceLibDir);
        try {
            const {cover: embedded} = await this.fb2Helper.getDescAndCover(file);
            return embedded ? await imageUtils.normalizeForFb2(embedded, this.config.tempDir,
                this.libraryToolDirs(book.sourceLibDir), this.config.converterPaths) : null;
        } finally {
            await fs.remove(file);
        }
    }

    async getEpubImage(libid, num, fileName, libFolder, sourceLibDir = '', archiveCache = new Map(), readerCache = null) {
        const subDir = num === -1 ? 'covers' : 'images';
        if (!archiveCache.has(subDir))
            archiveCache.set(subDir, await this.getBookAssetArchives(subDir, libFolder, sourceLibDir));
        for (const archive of archiveCache.get(subDir)) {
            const cachedReader = readerCache && readerCache.get(archive.file);
            const reader = cachedReader || new ZipReader(this.config);
            let data;
            try {
                if (!cachedReader) {
                    await reader.open(archive.file, false);
                    if (readerCache)
                        readerCache.set(archive.file, reader);
                }
                const entry = num === -1 ? String(libid) : `${libid}/${num}`;
                data = archive.batch?.get(entry);
                if (!data)
                    data = await reader.extractToBuf(entry);
            } catch (error) {
                if (isResourceError(error)) throw error;
                if (externalTools.isMissingToolError(error))
                    throw error;
                log(LM_WARN, `EPUB image ${archive.file}: ${error.message}`);
            } finally {
                if (!readerCache || !readerCache.has(archive.file))
                    await reader.close();
            }
            if (data && data.length)
                return await imageUtils.normalizeForEpub(data, fileName, this.config.tempDir,
                    this.libraryToolDirs(sourceLibDir), this.config.converterPaths);
        }
        return null;
    }

    async prepareEpubImageBatch(libid, images, libFolder, sourceLibDir, archiveCache, readerCache) {
        const names = new Set(images.filter(({num}) => num !== -1).map(({num}) => `${libid}/${num}`));
        if (names.size < 3 || names.size > 128 || !/^\d{1,32}$/.test(libid)) return;

        const archives = await this.getBookAssetArchives('images', libFolder, sourceLibDir);
        archiveCache.set('images', archives);
        if (archives.length !== 1) return; // Preserve precedence between multiple archives.
        const [archive] = archives;
        const reader = new ZipReader(this.config);
        try {
            await reader.open(archive.file, false);
            readerCache.set(archive.file, reader);
            archive.batch = await reader.tryExtractNumericBatch(names, 8 * 1024 * 1024);
        } catch (error) {
            if (!readerCache.has(archive.file)) await reader.close();
            if (isResourceError(error) || externalTools.isMissingToolError(error))
                throw error;
        }
    }

    async ensureAuthorInfoArchives() {
        if (this.authorInfoArchives && this.authorPictureArchives && this.authorToArchive)
            return;

        const lease = this.authorArchiveLease || (this.authorArchiveLease = {users:0, job:null});
        if (!lease.job) lease.job = this.buildAuthorInfoArchives().then(assets => {
            if (lease !== this.authorArchiveLease)
                throw Object.assign(new Error('Библиотека обновлена. Повторите запрос.'), {code:'INPX_LIBRARY_CHANGED'});
            Object.assign(this, assets);
        }).catch(error => {lease.job = null; throw error;});
        await lease.job;
    }

    async buildAuthorInfoArchives() {
        const authorInfoArchives = [], authorPictureArchives = [], authorToArchive = new Map();

        const sources = getEnabledLibrarySources(this.config);
        const scannedAuthorDirs = new Set();

        for (const source of sources) {
            const authorDirs = [
                ...await this.resolveLibraryAssetDirs('etc/authors', source.libDir),
                ...await this.resolveLibraryAssetDirs('authors', source.libDir),
            ];
            for (const authorsDir of authorDirs) {
                const dirKey = path.resolve(authorsDir).toLowerCase();
                if (scannedAuthorDirs.has(dirKey))
                    continue;

                scannedAuthorDirs.add(dirKey);

                const files = await fs.readdir(authorsDir);
                for (const file of files) {
                    if (!/^\d+\.(7z|zip)$/i.test(file))
                        continue;

                    const id = path.basename(file, path.extname(file));
                    authorInfoArchives.push({
                        id,
                        sourceId: source.id || '',
                        sourceLibDir: source.libDir || '',
                        file: `${authorsDir}/${file}`,
                    });
                }

                const picturesDir = `${authorsDir}/pictures`;
                if (!await fs.pathExists(picturesDir))
                    continue;

                const pictureFiles = await fs.readdir(picturesDir);
                for (const file of pictureFiles) {
                    if (!/^\d+\.(zip|7z)$/i.test(file))
                        continue;

                    const id = path.basename(file, path.extname(file));
                    authorPictureArchives.push({
                        id,
                        sourceId: source.id || '',
                        sourceLibDir: source.libDir || '',
                        file: `${picturesDir}/${file}`,
                    });
                }
            }
        }

        const bySourceAndId = (a, b) => {
            const sourceCompare = String(a.sourceId || '').localeCompare(String(b.sourceId || ''));
            if (sourceCompare)
                return sourceCompare;

            return parseInt(a.id, 10) - parseInt(b.id, 10);
        };

        authorInfoArchives.sort(bySourceAndId);
        authorPictureArchives.sort(bySourceAndId);

        for (const archive of authorInfoArchives) {
            const zipReader = new ZipReader();
            await zipReader.open(archive.file);

            try {
                for (const entry of Object.values(zipReader.entries)) {
                    const name = (entry.name || '').replace(/\\/g, '/');
                    if (!name || entry.isDirectory)
                        continue;

                    const hash = getAuthorArchiveEntryHash(name);
                    if (!hash)
                        continue;

                    if (!authorToArchive.has(hash))
                        authorToArchive.set(hash, []);

                    authorToArchive.get(hash).push({
                        archive,
                        entryName: name,
                    });
                }
            } finally {
                await zipReader.close();
            }
        }
        return {authorInfoArchives, authorPictureArchives, authorToArchive};
    }

    async getAuthorPictureByKey(authorKey, archiveId = '', sourceId = '') {
        await this.ensureAuthorInfoArchives();

        const archives = [];
        if (archiveId) {
            const exactArchive = this.authorPictureArchives.find(item => item.id === String(archiveId) && (!sourceId || item.sourceId === sourceId));
            if (exactArchive)
                archives.push(exactArchive);
        }

        archives.push(...this.authorPictureArchives.filter(item => {
            if (archives.includes(item))
                return false;

            return sourceId && item.sourceId === sourceId;
        }));
        archives.push(...this.authorPictureArchives.filter(item => !archives.includes(item)));

        for (const archive of archives) {
            const zipReader = new ZipReader();
            await zipReader.open(archive.file);

            try {
                const entryNames = Object.values(zipReader.entries)
                    .map(entry => Object.assign({}, entry, {name: entry.name.replace(/\\/g, '/')}))
                    .filter(entry => !entry.isDirectory && entry.name.startsWith(`${authorKey}/`))
                    .map(entry => entry.name)
                    .sort();

                for (const entryName of entryNames) {
                    try {
                        const data = await zipReader.extractToBuf(entryName);
                        const image = await imageUtils.normalizeForFb2(data, this.config.tempDir, this.libraryToolDirs(archive.sourceLibDir), this.config.converterPaths);
                        return `data:${image.contentType};base64,${image.data.toString('base64')}`;
                    } catch(e) {
                        log(LM_WARN, `author picture ${entryName}: ${e.message}`);
                    }
                }
            } finally {
                await zipReader.close();
            }
        }

        return '';
    }

    async findAuthorInfo(author) {
        await this.ensureAuthorInfoArchives();

        const hashed = flibraryAuthorHash(author);
        const matches = this.authorToArchive.get(hashed) || [];
        if (!hashed || !matches.length)
            return null;

        for (const match of matches) {
            const archive = match.archive;
            const entryName = match.entryName || hashed;
            const zipReader = new ZipReader();
            await zipReader.open(archive.file, false);

            let html = '';
            try {
                html = decodeHtmlBuffer(await zipReader.extractToBuf(entryName));
            } catch(e) {
                log(LM_WARN, `author info ${archive.file}:${entryName}: ${e.message}`);
                continue;
            } finally {
                await zipReader.close();
            }

            return {
                key: hashed,
                html,
                text: stripHtml(html),
                photo: await this.getAuthorPictureByKey(hashed, archive.id, archive.sourceId),
            };
        }

        return null;
    }

    async getAuthorInfo(authorId, author) {
        let authorName = author || '';
        if (!authorName && authorId) {
            const rows = this.db.nativeCatalogue ? await this.dbSearcher.readNameRows('author',[authorId])
                : await this.db.select({table:'author',where:`@@id(${this.db.esc(authorId)})`});
            if (rows.length) authorName = rows[0].value ?? rows[0].name.toLowerCase();
        }

        const normalized = normalizeAuthorText(authorName);
        if (!normalized)
            return {authorInfo: null};

        const cacheKey = flibraryAuthorHash(authorName);
        if (this.authorInfoCache.has(cacheKey))
            return {authorInfo: this.authorInfoCache.get(cacheKey)};

        const lease = this.authorArchiveLease || (this.authorArchiveLease = {users:0, job:null});
        clearTimeout(lease.timer); lease.users++;
        const db = this.db, generation = this.libraryAssetGeneration;
        try {
            const authorInfo = this.remoteLib?.metadata ? await this.remoteLib.metadata.author(authorName) : await this.findAuthorInfo(authorName);
            this.checkLibraryAssetState(generation, db);
            this.authorInfoCache.set(cacheKey, authorInfo);
            return {authorInfo};
        } finally {
            if (!--lease.users) {
                lease.timer = setTimeout(() => {
                    if (this.authorArchiveLease !== lease) return;
                    lease.job = null; this.authorInfoArchives = null; this.authorPictureArchives = null; this.authorToArchive = null;
                }, 30000);
                lease.timer.unref?.();
            }
        }
    }

    async injectFblibraryImages(bookFile, libid, sourceLibDir = '', libFolder = '') {
        const images = await this.getFblibraryImages(libid, sourceLibDir, libFolder);
        const cover = await this.getFblibraryCover(libid, sourceLibDir, libFolder);
        if (!images.length && !cover)
            return false;

        let data = await fs.readFile(bookFile);
        data = this.fb2Helper.checkEncoding(data);
        let text = data.toString();

        if (!/<FictionBook[\s>]/i.test(text) || !/<\/FictionBook>\s*$/i.test(text))
            return false;

        const existingBinaryIds = new Set();
        for (const match of text.matchAll(/<binary\b[^>]*\bid=(['"])(.*?)\1/gi))
            existingBinaryIds.add(match[2]);

        let coverHrefId = '';
        const coverHrefMatch = text.match(/<coverpage\b[\s\S]*?<image\b[^>]*?(?:l:href|xlink:href|href)=["']#?([^"']+)["'][^>]*\/?>[\s\S]*?<\/coverpage>/i);
        if (coverHrefMatch)
            coverHrefId = String(coverHrefMatch[1] || '').trim();

        const binaries = [];
        const effectiveCover = (cover && coverHrefId && !existingBinaryIds.has(coverHrefId))
            ? Object.assign({}, cover, {id: coverHrefId})
            : cover;
        const assets = (effectiveCover && !images.some(image => image.id === effectiveCover.id) ? [effectiveCover, ...images] : images);
        for (const image of assets) {
            if (existingBinaryIds.has(image.id))
                continue;

            const base64 = image.data.toString('base64');
            binaries.push(`<binary id="${image.id}" content-type="${image.contentType}">${base64}</binary>`);
        }

        let coverLinked = false;
        if (effectiveCover) {
            coverLinked = /<coverpage\b[\s\S]*?<image\b[^>]*?(?:l:href|xlink:href|href)=["']#?[^"']+["'][^>]*\/?>[\s\S]*?<\/coverpage>/i.test(text);
            if (!coverLinked) {
                const titleInfoRe = /<title-info\b[^>]*>/i;
                const titleInfoMatch = text.match(titleInfoRe);
                if (titleInfoMatch) {
                    const hrefAttr = 'xlink:href';
                    const coverpage = `\n<coverpage><image ${hrefAttr}="#${effectiveCover.id}"/></coverpage>`;
                    const insertAt = titleInfoMatch.index + titleInfoMatch[0].length;
                    text = `${text.slice(0, insertAt)}${coverpage}${text.slice(insertAt)}`;
                    coverLinked = true;
                }
            }
        }

        if (!binaries.length && !coverLinked)
            return false;

        text = text.replace(/<\/FictionBook>\s*$/i, `\n${binaries.join('\n')}\n</FictionBook>`);
        await fs.writeFile(bookFile, text);

        return (binaries.length > 0 || coverLinked);
    }

    async shouldInjectFblibraryImages(bookFile, libFolder = '', hasBinary) {
        if (path.extname(String(libFolder || '')).toLowerCase() === '.7z')
            return true;
        if (typeof hasBinary==='boolean') return !hasBinary;

        let data = await fs.readFile(bookFile);
        data = this.fb2Helper.checkEncoding(data);
        const text = data.toString();

        return !/<binary\b/i.test(text);
    }

    async restoreBook(bookUid, libFolder, libFile, downFileName, sourceLibDir = '') {
        const db = this.db;
        const epub = path.extname(libFile).toLowerCase() === '.epub';

        let extractedFile = '';
        let cached;
        const assetVersion = assetVersionFor(path.extname(libFile).slice(1));
        const descriptor = {bookUid, libFolder, libFile, sourceLibDir, downFileName, assetVersion};

        if (!this.remoteLib) {
            extractedFile = await this.extractBook(libFolder, libFile, sourceLibDir);
            if (path.extname(libFile).toLowerCase() === '.fb2') {
                try {
                    const native = await require('./RustBookCache').normalizeFb2(extractedFile);
                    if (!native) {
                        const data = await fs.readFile(extractedFile);
                        const normalized = this.fb2Helper.checkEncoding(await this.fb2Helper.decompressIfNeeded(data));
                        if (!normalized.equals(data)) await fs.writeFile(extractedFile, normalized);
                    }
                    const libid = parseInt(path.basename(libFile, path.extname(libFile)), 10);
                    const injected = libid && await this.shouldInjectFblibraryImages(extractedFile,libFolder,native?.hasBinary)
                        && await this.injectFblibraryImages(extractedFile,libid,sourceLibDir,libFolder);
                    if (native?.hasBinary!==false || injected)
                        await require('./Fb2Images').normalizeEmbeddedImages(extractedFile, this.config, this.libraryToolDirs(sourceLibDir));
                } catch (error) {
                    await fs.remove(extractedFile);
                    throw error;
                }
            } else if (epub) {
                const libid = path.basename(libFile, path.extname(libFile));
                const archiveCache = new Map();
                const readerCache = new Map();
                try {
                    await epubRestorer.restore(extractedFile, this.config,
                        (num, name) => this.getEpubImage(libid, num, name, libFolder, sourceLibDir, archiveCache, readerCache),
                        images => this.prepareEpubImageBatch(libid, images, libFolder, sourceLibDir, archiveCache, readerCache));
                } catch (error) {
                    await fs.remove(extractedFile);
                    throw error;
                } finally {
                    await Promise.all([...readerCache.values()].map(reader => reader.close()));
                }
            }
            try {
                cached = await bookFileCache.publish(this.config.bookDir,this.config.tempDir,extractedFile,descriptor,epub);
            } finally {await fs.remove(extractedFile);}
        } else {
            const hash = await this.remoteLib.downloadBook(bookUid);
            await bookFileCache.registerRemote(this.config.bookDir,hash,descriptor);
            cached = {hash,size:0};
        }

        this.scheduleCacheClean('после подготовки книги');
        const {hash,size} = cached;
        await require('./CatalogueServiceCache').saveFileHash(db,{id:bookUid,hash,size,assetVersion});
        return `${this.config.bookPathStatic}/${hash}`;
    }

    //одновременные запросы одной книги (карточка в фоне, «Читать», «Скачать»)
    //ждут одну подготовку
    async getBookLink(bookUid, restriction = null) {
        if (profileGenreFilter.isActive(restriction))
            await this.assertBookAllowedForFilter(bookUid, restriction);
        return await this.runForeground(async() => {
            this.checkMyState();
            const generation = this.libraryAssetGeneration;
            const db = this.db;
            if (!this.bookLinkJobs)
                this.bookLinkJobs = new Map();

            const key = JSON.stringify([bookUid, generation || 0]);
            let job = this.bookLinkJobs.get(key);
            if (!job) {
                job = this.prepareBookLink(bookUid).finally(() => this.bookLinkJobs.delete(key));
                this.bookLinkJobs.set(key, job);
            }

            //вызывающие дополняют результат, поэтому каждому своя копия
            const result = await job;
            this.checkLibraryAssetState(generation, db);
            return Object.assign({}, result);
        });
    }

    checkLibraryAssetState(generation, db) {
        this.checkMyState();
        if (generation !== this.libraryAssetGeneration || db !== this.db)
            throw Object.assign(new Error('Библиотека обновлена. Повторите открытие книги.'), {code: 'INPX_LIBRARY_CHANGED'});
    }

    async prepareBookLink(bookUid) {
        this.checkMyState();

        try {
            const db = this.db;
            let link = '';
            let size = 0;

            //найдем downFileName, libFolder, libFile
            let rows = await require('./CatalogueRows').byUids(db,bookUid);
            if (!rows.length)
                throw new Error('404 Файл не найден');

            const book = rows[0];
            let downFileName = book.file;
            const authors = book.author.split(',');
            let author = authors[0];
            author = author.split(' ').filter(r => r.trim());
            for (let i = 1; i < author.length; i++)
                author[i] = `${(i === 1 ? ' ' : '')}${author[i][0]}.`;
            if (authors.length > 1)
                author.push(' и др.');

            const at = [author.join(''), (book.title ? `_${book.title}` : '')];
            downFileName = utils.makeValidFileNameOrEmpty(at.filter(r => r).join(''))
                || utils.makeValidFileNameOrEmpty(at[0])
                || utils.makeValidFileNameOrEmpty(at[1])
                || downFileName;
            if (downFileName.length > 50)
                downFileName = `${downFileName.substring(0, 50)}_`;

            const ext = `.${book.ext}`;
            if (downFileName.substring(downFileName.length - ext.length) != ext)
                downFileName += ext;
            const defaultDownFileName = downFileName;
            downFileName = bookNaming.filename(book, downFileName, book.ext, this.config);

            const libFolder = book.folder;
            const libFile = `${book.file}${ext}`;
            const sourceLibDir = book.sourceLibDir || this.config.libDir;

            //найдем хеш
            rows = await require('./CatalogueServiceCache').fileHashesByIds(db,bookUid);
            if (rows.length) {//хеш найден по bookUid
                const hash = rows[0].hash;
                const desc = await bookFileCache.inspect(this.config.bookDir,hash,{assetVersion:assetVersionFor(book.ext)});
                if (desc) {
                    link = `${this.config.bookPathStatic}/${hash}`;
                    size = desc.size || 0;
                }
            }

            if (!link) {
                if (!this.pendingBookRestores)
                    this.pendingBookRestores = new Map();
                const pending = this.pendingBookRestores;
                const key = JSON.stringify([bookUid, libFolder, libFile, sourceLibDir, this.libraryAssetGeneration]);
                if (!pending.has(key)) {
                    pending.set(key, this.restoreBook(bookUid, libFolder, libFile, defaultDownFileName, sourceLibDir)
                        .finally(() => pending.delete(key)));
                }
                link = await pending.get(key);
                const desc = await fs.readJson(`${this.config.bookDir}/${path.basename(link)}.d.json`);
                size = desc.size || 0;
            }

            if (!link)
                throw new Error('404 Файл не найден');

            return {link, libFolder, libFile, downFileName, size};
        } catch(e) {
            log(LM_ERR, `getBookLink error: ${e.message}`);
            if (e.message.indexOf('ENOENT') >= 0)
                throw new Error('404 Файл не найден');
            throw e;
        }
    }

    async getPreparedBookFile(bookUid, format = '', preference = 'original') {
        const bookLink = await this.getBookLink(bookUid);
        const rows = await require('./CatalogueRows').byUids(this.db,bookUid);
        if (!rows.length)
            throw new Error('404 Файл не найден');
        return await this.prepareBookFile(bookLink, rows[0], format, preference);
    }

    async prepareBookFile({link, downFileName, size}, book, format = '', preference = 'original') {
        const hash = path.basename(link);
        const gzipFile = `${this.config.bookDir}/${hash}`;
        const rawFile = `${gzipFile}.raw`;

        let cacheChanged = await utils.ensureGunzipFile(gzipFile, rawFile, size);

        await utils.touchFile(gzipFile);
        await utils.touchFile(rawFile);

        let preparedFile = rawFile;
        let preparedFileName = downFileName;
        const sourceFormat = String(book.ext || '').toLowerCase();
        const selected = bookFormats.resolve(sourceFormat, bookConverter.formatSettings(this.config), preference, format);
        const targetFormat = selected === 'raw' ? '' : selected;

        if (targetFormat && targetFormat !== sourceFormat) {
            const prepared = await bookConverter.prepareConvertedFile({
                inputFile: rawFile,
                cacheBasePath: gzipFile,
                format: targetFormat,
                sourceFileName: downFileName,
                downFileName,
                book,
                config: this.config,
                unsupportedMessage: `Неподдерживаемый формат отправки: ${targetFormat}`,
                disabledMessage: 'Конвертация книг отключена в текущем образе.',
            });
            preparedFile = prepared.filePath;
            preparedFileName = prepared.downloadName;
            if (prepared.created)
                cacheChanged = true;
            await utils.touchFile(preparedFile);
        }

        if (cacheChanged)
            this.scheduleCacheClean('после обновления книжного кэша');

        return {
            book,
            rawFile: preparedFile,
            downFileName: preparedFileName,
        };
    }

    async getDeliveryBookFile(bookUid, format, user, channel) {
        const prepared = await this.getPreparedBookFile(bookUid, format, bookFormats.preference(user, channel));
        if (user?.[`${channel}AsZip`] !== true) return prepared;
        const archived = await require('./BookDeliveryArchive').prepare(prepared);
        this.scheduleCacheClean('после подготовки ZIP для отправки');
        return archived;
    }

    async sendBookToTelegram(bookUid, format = '', userId = '', options = {}) {
        const data = await this.readingListStore.load();
        const currentUser = userId ? data.users.find(user => user.id === userId) : data.users[0];
        if (!currentUser) throw new Error('Профиль не найден');
        if (options.authorize) await options.authorize();
        const chatId = String(options.chatId || currentUser.telegramChatId || '').trim();
        if (!this.config.telegramShareEnabled)
            throw new Error('Отправка в Telegram отключена в настройках');
        if (!this.config.telegramBotToken)
            throw new Error('Telegram bot token не указан');
        if (!chatId)
            throw new Error('Telegram chat id не указан в текущем профиле пользователя');

        const {book, rawFile, downFileName} = await this.getDeliveryBookFile(bookUid, format, currentUser, 'telegram');
        if ((await fs.stat(rawFile)).size > 50 * 1024 * 1024) throw new Error('Telegram принимает файлы не больше 50 МБ');
        if (options.signal?.aborted) throw options.signal.reason;
        if (options.beforeSend) await options.beforeSend();
        if (options.authorize) await options.authorize();
        if (!this.config.telegramShareEnabled || !this.config.telegramBotToken) throw new Error('Telegram отключён');
        this.addAdminEvent('info', 'delivery', `Отправка книги в Telegram: ${book.title || downFileName}`);
        const url = `https://api.telegram.org/bot${this.config.telegramBotToken}/sendDocument`;
        const form = new FormData();

        form.append('chat_id', chatId);
        const caption = formatTemplate(this.config.telegramCaptionTemplate, book).trim();
        form.append('caption',caption.length>1024 ? caption.slice(0,1023).replace(/[\ud800-\udbff]$/,'').trimEnd()+'…' : caption);
        const document=fs.createReadStream(rawFile);
        form.append('document', document, downFileName);

        let response,network;
        try {
            network=telegramTransport.requestOptions(this.config,{timeout:300000});
            response = await axios.post(url, form, {
            ...network,
            headers: form.getHeaders(),
            maxBodyLength: Infinity,
            maxContentLength: Infinity,
            timeout: 300000,
            signal: options.signal,
        });} catch(error) {throw telegramTransport.safeError(error,this.config,this.config.telegramBotToken);}
        finally {document.destroy();form.destroy();network?.httpsAgent?.destroy();}

        if (!response.data || response.data.ok !== true)
            throw new Error('Telegram API не принял файл');

        this.addAdminEvent('info', 'delivery', `Книга отправлена в Telegram: ${book.title || downFileName}`);
        return {success: true};
    }

    async sendBookToEmail(bookUid, format = '', userId = '') {
        const {currentUser} = await this.readingListStore.getUsers(userId);
        const emailTo = String((currentUser && currentUser.emailTo) || this.config.emailTo || '').trim();
        if (!this.config.emailShareEnabled || !this.config.smtpHost || !emailTo)
            throw new Error('Отправка на email не настроена');

        const {book, rawFile, downFileName} = await this.getDeliveryBookFile(bookUid, format, currentUser, 'email');
        this.addAdminEvent('info', 'delivery', `Отправка книги на email: ${book.title || downFileName}`, {
            to: emailTo,
            format: path.extname(downFileName).slice(1) || book.ext || '',
        });
        const transporter = nodemailer.createTransport(this.buildSmtpTransportOptions());

        const subject = [book.author, book.title].filter(Boolean).join(' - ') || downFileName;
        try {
            await transporter.sendMail({
                from: this.config.emailFrom || this.config.smtpUser || 'inpx-web@localhost',
                to: emailTo,
                subject: `Книга: ${subject}`,
                text: `Во вложении книга "${book.title || downFileName}".`,
                attachments: [
                    {
                        filename: downFileName,
                        path: rawFile,
                    },
                ],
            });
        } catch (err) {
            const response = String((err && (err.response || err.message)) || 'SMTP error');
            const code = (err && (err.responseCode || err.code)) || '';
            const message = `Email не отправлен: ${response}`;
            this.addAdminEvent('error', 'delivery', message, {
                to: emailTo,
                code,
                command: err && err.command,
                rejected: err && err.rejected,
                rejectedErrors: err && err.rejectedErrors ? err.rejectedErrors.map(item => ({
                    recipient: item.recipient,
                    response: item.response,
                    responseCode: item.responseCode,
                    command: item.command,
                })) : undefined,
            });
            throw new Error(message);
        }

        this.addAdminEvent('info', 'delivery', `Книга отправлена на email: ${book.title || downFileName}`);
        return {success: true};
    }

    extractFb2Contents(parser) {
        const result = [];
        const getNodeText = (node) => {
            const parts = [];
            node.eachDeepSelf((item) => {
                if (item.type === parser.TEXT || item.type === parser.CDATA)
                    parts.push(item.value);
            });

            return parts.join(' ').replace(/\s+/g, ' ').trim();
        };

        const walk = (sections, level = 0) => {
            for (const section of sections) {
                const titleNode = section.$$('\/title/');
                let title = '';
                if (titleNode && titleNode.count)
                    title = getNodeText(titleNode);

                if (title)
                    result.push({title, level});

                const childSections = section.$$array('/section');
                if (childSections.length)
                    walk(childSections, level + 1);
            }
        };

        for (const body of parser.$$array('/body')) {
            const attrs = body.attrs() || {};
            const bodyName = String(attrs.name || '').trim().toLowerCase();
            if (bodyName === 'notes')
                continue;

            walk(body.$$array('/section'));
        }

        return result.slice(0, 200);
    }

    extractFb2NodeText(node, parser) {
        if (!node)
            return '';

        const parts = [];
        node.eachDeepSelf((item) => {
            if (item.type === parser.TEXT || item.type === parser.CDATA)
                parts.push(item.value);
        });

        return parts.join(' ').replace(/\s+/g, ' ').trim();
    }

    extractFb2AnnotationMeta(parser) {
        const result = {
            epigraph: [],
            epigraphAuthor: '',
            stats: {
                letters: 0,
                words: 0,
                pages: 0,
                images: 0,
            },
        };

        const topEpigraphs = parser.$$array('/body/epigraph');
        if (topEpigraphs.length) {
            const lines = [];
            let author = '';

            for (const epigraph of topEpigraphs) {
                for (const p of epigraph.$$array('/p')) {
                    const text = this.extractFb2NodeText(p, parser);
                    if (text)
                        lines.push(text);
                }

                if (!author) {
                    const textAuthor = epigraph.$$('\/text-author/');
                    const value = this.extractFb2NodeText(textAuthor, parser);
                    if (value)
                        author = value;
                }
            }

            result.epigraph = lines.slice(0, 12);
            result.epigraphAuthor = author;
        }

        const textParts = [];
        for (const body of parser.$$array('/body')) {
            body.eachDeepSelf((item) => {
                if (item.type === parser.TEXT || item.type === parser.CDATA)
                    textParts.push(item.value);
            });
        }

        const fullText = textParts.join(' ').replace(/\s+/g, ' ').trim();
        const letters = fullText.replace(/\s+/g, '').length;
        const words = (fullText ? fullText.split(/\s+/).filter(Boolean).length : 0);
        const pages = (words ? Math.max(1, Math.round((words / 250) * 10) / 10) : 0);

        let images = 0;
        for (const node of parser.$$array('/binary')) {
            const attrs = node.attrs() || {};
            const contentType = String(attrs['content-type'] || '').toLowerCase();
            if (contentType.startsWith('image/'))
                images++;
        }

        result.stats = {letters, words, pages, images};

        return result;
    }

    async getReviewArchiveState(sourceLibDir = '', onProgress = null) {
        if (this.remoteLib?.metadata) {
            const remote = await this.remoteLib.metadata.ratingIndex(onProgress);
            return {signature:`remote:${remote.signature}`, archives:[]};
        }
        const libDir = sourceLibDir || this.config.libDir;
        const dirs = [
            ...await this.resolveLibraryAssetDirs('reviews', libDir),
            ...await this.resolveLibraryAssetDirs('etc/reviews', libDir),
        ];
        const state = await libraryReviews.snapshot(dirs);
        // Include the source even when no review directories exist.
        state.signature = utils.getBufHash(`${path.resolve(libDir)}:${state.signature}`, 'sha256', 'hex');
        if (!this.reviewArchiveStates)
            this.reviewArchiveStates = new Map();
        const cached = this.reviewArchiveStates.get(libDir);
        if (cached && cached.signature === state.signature)
            return cached;
        clearTimeout(cached?.idleTimer);
        this.reviewArchiveStates.set(libDir, state);
        return state;
    }

    async withReviewAssets(state, task) {
        clearTimeout(state.idleTimer);
        state.users = (state.users || 0) + 1;
        try {return await task();} finally {
            if (!--state.users) {
                state.idleTimer = setTimeout(() => {
                    state.indexPromise = null;
                    state.ratingsPromise = null;
                }, 30000);
                state.idleTimer.unref?.();
            }
        }
    }

    async getReviewArchives(sourceLibDir = '') {
        return (await this.getReviewArchiveState(sourceLibDir)).archives;
    }

    metadataBookUid(book = {}) {
        return String(book._uid || book.uid || book.bookUid || '').trim();
    }

    applyMetadataOverrideToBook(book = {}, overrides = {}) {
        const uid = this.metadataBookUid(book);
        const override = uid ? overrides[uid] : null;
        if (!override)
            return book;

        for (const field of ['title', 'author', 'series', 'serno']) {
            if (utils.hasProp(override, field))
                book[field] = override[field];
        }
        book.metadataOverridden = true;
        book.metadataOverrideUpdatedAt = override.updatedAt || '';
        return book;
    }

    applyMetadataOverridesToRows(rows = [], overrides = {}) {
        for (const row of (Array.isArray(rows) ? rows : [])) {
            this.applyMetadataOverrideToBook(row, overrides);
            if (Array.isArray(row.books))
                row.books.forEach((book) => this.applyMetadataOverrideToBook(book, overrides));
        }
    }

    applyPreparedBookSize(book, size) {
        if (!Number.isSafeInteger(size) || size <= 0)
            return;
        if (!utils.hasProp(book, 'inpxSize'))
            book.inpxSize = book.size;
        book.size = size;
    }

    async applyPreparedBookSizesToRows(rows = []) {
        const books = rows.flatMap(row => [row, ...(Array.isArray(row.books) ? row.books : [])])
            .filter(book => this.metadataBookUid(book));
        if (!books.length || !this.db || !this.config.bookDir)
            return;
        const ids = Array.from(new Set(books.map(book => this.metadataBookUid(book))));
        const versions = new Map(books.map(book => [this.metadataBookUid(book), assetVersionFor(book.ext)]));
        const hashes = await require('./CatalogueServiceCache').fileHashesByIds(this.db,ids);
        const sizes = new Map();
        if (!this.preparedBookSizes)
            this.preparedBookSizes = new Map();
        for (const item of hashes) {
            if (typeof item.hash !== 'string' || !item.hash || path.basename(item.hash) !== item.hash)
                continue;
            const version = versions.get(item.id);
            let size = item.assetVersion === version ? item.size : 0;
            if (!Number.isSafeInteger(size) || size <= 0) {
                const key = JSON.stringify([item.id, item.hash, version]);
                if (!this.preparedBookSizes.has(key)) {
                    size = 0;
                    try {
                        const desc = await fs.readJson(path.join(this.config.bookDir, `${item.hash}.d.json`));
                        if (desc.assetVersion === version)
                            size = desc.size;
                    } catch (_) {
                        // A missing or old prepared cache must not break the catalog.
                    }
                    if (this.preparedBookSizes.size >= 1000)
                        this.preparedBookSizes.delete(this.preparedBookSizes.keys().next().value);
                    this.preparedBookSizes.set(key, size);
                }
                size = this.preparedBookSizes.get(key);
            }
            sizes.set(item.id, size);
        }
        for (const book of books)
            this.applyPreparedBookSize(book, sizes.get(this.metadataBookUid(book)));
    }

    async applyMetadataOverridesToSearchResult(result = {}, overrides = null) {
        overrides ??= await this.readingListStore.getMetadataOverrides();
        this.applyMetadataOverridesToRows(result.found || [], overrides);
        this.applyMetadataOverridesToRows(result.books || [], overrides);
        await this.applyPreparedBookSizesToRows([...(result.found || []), ...(result.books || [])]);
        return result;
    }

    async ensureReviewIndex(sourceLibDir = '', state = null, onProgress = null) {
        state = state || await this.getReviewArchiveState(sourceLibDir);
        return require('./LoadProgress').sharedLoad(state,'indexPromise',
            {phase:'Подготовка индекса отзывов',done:0,total:null},
            progress => this.createReviewIndex(state.archives,progress),onProgress);
    }

    async createReviewIndex(archives, onProgress = null) {
        const reviewToArchives = new Map();
        const limit = Math.max(1, Number(this.config.reviewIndexMaxEntries) || 100000);
        let stored = 0, completed = 0;
        const total = archives.filter(archive => archive.id.toLowerCase() !== 'additional').length;
        onProgress?.({phase:'Проверка архивов отзывов',done:0,total,unit:'archives'});

        for (const [archiveIndex,archive] of archives.entries()) {
            if (archive.id.toLowerCase() === 'additional')
                continue;
            await reviewRuntime.run(async() => {
                const zipReader = new ZipReader(this.config);
                try {
                    await zipReader.open(archive.file);
                    for (const item of Object.values(zipReader.entries || {})) {
                        const entryName = String(item.name || '').replace(/\\/g, '/');
                        if (!entryName || item.isDirectory)
                            continue;

                        const key = libraryReviews.normalizeEntryKey(entryName);
                        if (!key) continue;
                        if (stored >= limit) {
                            reviewToArchives.fallbackArchives = archives.slice(archiveIndex).filter(item => item.id.toLowerCase() !== 'additional');
                            break;
                        }
                        const list = reviewToArchives.get(key) || [];
                        list.push({archive: archive.file, entryName});
                        reviewToArchives.set(key, list);
                        stored++;
                    }
                } catch(e) {
                    if (isResourceError(e)) throw e;
                    log(LM_WARN, `review archive ${archive.file}: ${e.message}`);
                } finally {
                    await zipReader.close();
                }
            });
            onProgress?.({phase:'Проверка архивов отзывов',done:++completed,total,unit:'archives'});
            if (reviewToArchives.fallbackArchives) break;
        }

        return reviewToArchives;
    }

    async getBookReviews(book, state = null, onProgress = null) {
        if (this.remoteLib?.metadata) return this.remoteLib.metadata.reviews(book._uid,onProgress);
        state = state || await this.getReviewArchiveState(book.sourceLibDir);
        return this.withReviewAssets(state, () => this.readBookReviews(book, state,onProgress));
    }

    async readBookReviews(book, state, onProgress = null) {
        const entryKey = libraryReviews.entryKey(book.folder, `${book.file}.${book.ext}`);
        const reviewIndex = await this.ensureReviewIndex(book.sourceLibDir, state,onProgress);
        const matches = [...reviewIndex.get(entryKey) || []];
        // Once the memory budget is reached, find this book in the remaining
        // archives on demand rather than retaining every book's review paths.
        const fallback = reviewIndex.fallbackArchives || [];
        let checked = 0;
        if (fallback.length) onProgress?.({phase:'Поиск отзывов в архивах',done:0,total:fallback.length,unit:'archives'});
        for (const archive of fallback) {
            await reviewRuntime.run(async() => {
                const reader = new ZipReader(this.config);
                try {
                    await reader.open(archive.file);
                    for (const item of Object.values(reader.entries || {})) {
                        if (!item.isDirectory && libraryReviews.normalizeEntryKey(item.name) === entryKey)
                            matches.push({archive:archive.file,entryName:item.name});
                    }
                } catch (error) {
                    if (isResourceError(error)) throw error;
                    log(LM_WARN, `review archive ${archive.file}: ${error.message}`);
                } finally {await reader.close();}
            });
            onProgress?.({phase:'Поиск отзывов в архивах',done:++checked,total:fallback.length,unit:'archives'});
        }
        const uniqueMatches = [...new Map(matches.map(match => [JSON.stringify([match.archive,match.entryName]),match])).values()];
        const reviews = [];
        const seen = new Set();
        let completed = 0;
        onProgress?.({phase:uniqueMatches.length ? 'Чтение отзывов книги' : 'Отзывы проверены',
            done:0,total:uniqueMatches.length || null,unit:'files'});

        const lists = await reviewRuntime.map(uniqueMatches, async(match) => {
            const zipReader = new ZipReader(this.config);
            try {
                await zipReader.open(match.archive, false);
                const parsed = JSON.parse(decodeArchiveText(await zipReader.extractToBuf(match.entryName)));
                const normalized = [];
                for (const item of (Array.isArray(parsed) ? parsed : [])) {
                    if (!item || typeof(item) !== 'object' || Array.isArray(item))
                        continue;
                    // A malformed field must not discard this archive's other
                    // reviews or make the entire book information unavailable.
                    try {
                        normalized.push({
                            name: String(item.name || '').trim() || 'Аноним',
                            time: String(item.time || '').trim(),
                            text: String(item.text || '').replace(/<br\s*\/?>/gi, '\n').trim(),
                        });
                    } catch (error) {
                        log(LM_WARN, `review item ${match.archive}:${match.entryName}: ${error.message}`);
                    }
                }
                return normalized;
            } catch(e) {
                if (isResourceError(e)) throw e;
                log(LM_WARN, `review entry ${match.archive}:${match.entryName}: ${e.message}`);
                return [];
            } finally {
                await zipReader.close();
                onProgress?.({phase:'Чтение отзывов книги',done:++completed,total:uniqueMatches.length,unit:'files'});
            }
        });

        for (const review of lists.flat()) {
            const key = JSON.stringify(review);
            if (!seen.has(key)) {
                seen.add(key);
                reviews.push(review);
            }
        }

        return reviews;
    }

    async getBookLibraryRating(book, state = null, onProgress = null) {
        if (this.remoteLib?.metadata) {
            onProgress?.({phase:'Получение оценки с удалённого сервера',done:0,total:null});
            return this.remoteLib.metadata.rating(book._uid);
        }
        state = state || await this.getReviewArchiveState(book.sourceLibDir);
        return this.withReviewAssets(state, async() => {
            const ratings = await this.ensureLibraryRatings(state,onProgress);
            return ratings.get(libraryReviews.entryKey(book.folder, `${book.file}.${book.ext}`)) || null;
        });
    }

    ensureLibraryRatings(state, onProgress = null) {
        return require('./LoadProgress').sharedLoad(state,'ratingsPromise',
            {phase:'Подготовка оценок читателей',done:0,total:null},
            progress => this.readLibraryRatings(state.archives,progress),onProgress);
    }

    async readLibraryRatings(archives, onProgress = null) {
        const ratings = new Map();
        onProgress?.({phase:'Поиск оценок читателей',done:0,total:null});
        for (const archive of archives.filter(item => item.id.toLowerCase() === 'additional')) {
            await reviewRuntime.run(async() => {
                const reader = new ZipReader(this.config);
                try {
                    await reader.open(archive.file, false);
                    await libraryReviews.ratingRows(reader,row => {
                        if (!row || typeof row.folder !== 'string' || typeof row.file !== 'string'
                            || !Number.isFinite(row.sum) || !Number.isSafeInteger(row.count)
                            || row.count <= 0 || row.sum <= 0 || row.sum > row.count * 5)
                            return;
                        const key = libraryReviews.entryKey(row.folder, row.file);
                        if (!ratings.has(key)) ratings.set(key, {value: row.sum / row.count, count: row.count});
                    },this.config.tempDir,onProgress);
                } catch (error) {
                    if (isResourceError(error)) throw error;
                    log(LM_WARN, `library ratings ${archive.file}: ${error.message}`);
                } finally {
                    await reader.close();
                }
            });
        }
        return ratings;
    }

    async getBookInfo(bookUid, options = {}) {
        if (profileGenreFilter.isActive(options.restriction))
            await this.assertBookAllowedForFilter(bookUid, options.restriction);
        return this.runForeground(() => this.shareBookJob('info', [bookUid, options.readerOnly === true], () => this.buildBookInfo(bookUid, options)));
    }

    // Keep only pending work, never parsed documents. A card, a reconnect, or
    // several reader requests for the same book must not parse it concurrently.
    async shareBookJob(kind, identity, work) {
        this.checkMyState();
        const db = this.db, generation = this.libraryAssetGeneration;
        if (!this.bookInfoJobs) this.bookInfoJobs = new Map();
        const key = JSON.stringify([kind, generation, ...identity]), jobs = this.bookInfoJobs;
        let job = jobs.get(key);
        if (!job) {
            job = Promise.resolve().then(() => {this.checkLibraryAssetState(generation, db); return work();})
                .finally(() => {if (jobs.get(key) === job) jobs.delete(key);});
            jobs.set(key, job);
        }
        const result = await job;
        this.checkLibraryAssetState(generation, db);
        // Profile metadata and response envelopes may be decorated by callers.
        return {...result, bookInfo: {...result.bookInfo, book: {...result.bookInfo.book}}};
    }

    async buildBookInfo(bookUid, options = {}) {
        this.checkMyState();

        try {
            const db = this.db;

            let bookInfo = await this.getBookLink(bookUid);
            const hash = path.basename(bookInfo.link);
            const bookFile = `${this.config.bookDir}/${hash}`;
            const bookFileInfo = `${bookFile}.i.json`;

            let rows = await require('./CatalogueRows').byUids(db,bookUid);
            if (!rows.length)
                throw new Error('404 Файл не найден');
            const book = {...rows[0]};
            this.applyPreparedBookSize(book, bookInfo.size);
            if (String(book.ext).toLowerCase() === 'epub' && options.readerOnly === true) {
                if (!bookFormats.canRead(book.ext, this.config))
                    throw new Error('Для чтения EPUB включите конвертацию в FB2 в настройках сервера.');
                const generation = this.libraryAssetGeneration;
                const prepared = await this.prepareBookFile(bookInfo, rows[0], 'fb2');
                const infoFile = `${prepared.rawFile}.reader-info.json`;
                let info = await fs.readJson(infoFile).catch(() => null);
                if (!info || info.version !== 'epub-reader-v2' || info.coverFile && !await fs.pathExists(path.join(this.config.bookDir, info.coverFile))) {
                    const {fb2, cover, coverExt} = await this.fb2Helper.getDescAndCover(prepared.rawFile);
                    let coverFile = '';
                    if (cover) {
                        const ext = cover.subarray(0, 4).toString() === 'RIFF' ? '.webp' : cover.subarray(0, 3).toString() === 'GIF' ? '.gif' : coverExt;
                        coverFile = path.basename(prepared.rawFile) + ext;
                        this.checkLibraryAssetState(generation, db);
                        await writeFileAtomic(path.join(this.config.bookDir, coverFile), cover);
                    }
                    info = {version:'epub-reader-v2', coverFile, fb2:fb2.rawNodes, contents:this.extractFb2Contents(fb2), annotationMeta:this.extractFb2AnnotationMeta(fb2)};
                    this.checkLibraryAssetState(generation, db);
                    await writeFileAtomic(infoFile, JSON.stringify(info));
                } else await utils.touchFile(infoFile);
                const overrides = await this.readingListStore.getMetadataOverrides();
                this.checkLibraryAssetState(generation, db);
                this.applyMetadataOverrideToBook(book, overrides);
                return {bookInfo:{book, contentVersion:`${path.basename(prepared.rawFile)}:epub-reader-v2`, fb2:info.fb2, contents:info.contents, annotationMeta:info.annotationMeta,
                    cover:info.coverFile ? `${this.config.bookPathStatic}/${encodeURIComponent(info.coverFile)}` : ''}};
            }
            // Reader opening only needs the document. Review archives may be
            // large and have their own cold-cache indexing cost.
            const reviewState = options.readerOnly === true ? null : await this.getReviewArchiveState(book.sourceLibDir);
            const refreshReviews = async(info) => {
                if (!reviewState) return;
                [info.reviews, info.libraryRating] = await Promise.all([
                    this.getBookReviews(book, reviewState), this.getBookLibraryRating(book, reviewState),
                ]);
                info.reviewSignature = reviewState.signature;
            };

            const restoreBookInfo = async(info) => {
                const result = {};

                result.book = book;
                result.cover = '';
                result.fb2 = false;
                result.contents = [];
                result.annotationMeta = null;
                result.reviews = [];
                result.infoVersion = bookInfoVersion;
                let parser = null;

                if (book.ext == 'fb2') {
                    const {fb2, cover, coverExt} = await this.fb2Helper.getDescAndCover(bookFile);
                    parser = fb2;
                    result.fb2 = fb2.rawNodes;
                    result.contents = this.extractFb2Contents(fb2);
                    result.annotationMeta = this.extractFb2AnnotationMeta(fb2);

                    if (cover) {
                        result.cover = `${this.config.bookPathStatic}/${hash}${coverExt}`;
                        await fs.writeFile(`${bookFile}${coverExt}`, cover);
                    }
                }

                await refreshReviews(result);

                Object.assign(info, result);

                await writeFileAtomic(bookFileInfo, JSON.stringify(info));

                if (this.config.branch === 'development') {
                    await fs.writeFile(`${bookFile}.dev`, `${JSON.stringify(info, null, 2)}\n\n${parser ? parser.toString({format: true}) : ''}`);
                }
            };

            if (!await fs.pathExists(bookFileInfo)) {
                await restoreBookInfo(bookInfo);
            } else {
                await utils.touchFile(bookFileInfo);
                const info = await fs.readFile(bookFileInfo, 'utf-8');
                const tmpInfo = JSON.parse(info);

                //проверим существование файла обложки, восстановим если нету
                let coverFile = '';
                if (tmpInfo.cover)
                    coverFile = path.join(this.config.bookDir, path.basename(tmpInfo.cover));

                if (book.id != tmpInfo.book.id || tmpInfo.infoVersion !== bookInfoVersion || (coverFile && !await fs.pathExists(coverFile))) {
                    await restoreBookInfo(bookInfo);
                } else {
                    bookInfo = tmpInfo;
                    bookInfo.book = book;
                    if (reviewState && tmpInfo.reviewSignature !== reviewState.signature) {
                        await refreshReviews(bookInfo);
                        await writeFileAtomic(bookFileInfo, JSON.stringify(bookInfo));
                    }
                }
            }

            const overrides = await this.readingListStore.getMetadataOverrides();
            if (bookInfo && bookInfo.book)
                this.applyMetadataOverrideToBook(bookInfo.book, overrides);
            bookInfo.contentVersion = `${hash}:${bookInfoVersion}`;
            return {bookInfo};
        } catch(e) {
            log(LM_ERR, `getBookInfo error: ${e.message}`);
            if (e.message.indexOf('ENOENT') >= 0)
                throw new Error('404 Файл не найден');
            throw e;
        }
    }

    //Полная подготовка книги в фоне, по одной книге за раз
    prepareBookInBackground(bookUid) {
        if (!this.backgroundBookQueue)
            this.backgroundBookQueue = new LockQueue(8);

        const generation = this.libraryAssetGeneration;
        return resourceRuntime.withBackground(async() => {
            await this.backgroundBookQueue.get();
            try {
                if (generation !== this.libraryAssetGeneration)
                    return;
                await this.runBackground(() => generation === this.libraryAssetGeneration ? this.getBookLink(bookUid) : null);
            } finally {
                this.backgroundBookQueue.ret();
            }
        }).catch(e => log(LM_WARN, `background book preparation ${bookUid}: ${e.message}`));
    }

    //Карточке книги нужны описание FB2, содержание и отзывы. Иллюстрации и обложку
    //не извлекаем: обложку клиент берёт из /cover/by-uid, иллюстрации - из getBookGallery
    async getBookCardInfo(bookUid, {lazyExtras = false, restriction = null} = {}) {
        if (profileGenreFilter.isActive(restriction))
            await this.assertBookAllowedForFilter(bookUid, restriction);
        return await this.runForeground(() => this.shareBookJob('card', [bookUid, lazyExtras], () => this.buildBookCard(bookUid, {lazyExtras})));
    }

    async buildBookCard(bookUid, {lazyExtras = false} = {}) {
        this.checkMyState();

        const db = this.db;
        const generation = this.libraryAssetGeneration;
        const rows = await require('./CatalogueRows').byUids(db,bookUid);
        if (!rows.length)
            throw new Error('404 Файл не найден');
        const book = {...rows[0]};
        if (String(book.ext).toLowerCase() !== 'fb2' || this.remoteLib) {
            if (!lazyExtras) return await this.getBookInfo(bookUid);
            const overrides = await this.readingListStore.getMetadataOverrides();
            this.applyMetadataOverrideToBook(book, overrides);
            return {bookInfo:{book, cover:'', fb2:false, contents:[], reviews:[], libraryRating:null, reviewsDeferred:true}};
        }

        const dbConfig = await this.dbConfig();
        this.checkLibraryAssetState(generation, db);
        // Persistent cache identity must survive restarts, but change after a
        // reindex or source replacement. Separate files also isolate late writes
        // from a request that started against the previous index.
        const fingerprint = utils.getBufHash(JSON.stringify([bookUid, dbConfig.inpxHash || '', book._recordHash || '',
            book.sourceId, book.sourceLibDir || this.config.libDir, book.folder, book.file, book.ext]), 'sha256', 'hex');
        // Old complete-card files can contain large review lists. The lazy path
        // must not even parse those lists merely to display a description.
        const cardFile = `${this.config.bookDir}/${fingerprint}.${lazyExtras ? 'core-card' : 'card'}.json`;
        let card = await fs.readJson(cardFile).catch(() => null);
        let changed = false;
        if (!card || card.bookId !== book.id || card.version !== bookCardVersion) {
            card = Object.assign({bookId: book.id, version: bookCardVersion}, await this.readBookCardFb2(book));
            changed = true;
        }

        //ошибка отзывов не мешает показать описание; без reviewSignature отзывы перечитаются при следующем открытии
        try {
            if (!lazyExtras) {
            const reviewState = await this.getReviewArchiveState(book.sourceLibDir);
            if (card.reviewSignature !== reviewState.signature) {
                [card.reviews, card.libraryRating] = await Promise.all([
                    this.getBookReviews(book, reviewState), this.getBookLibraryRating(book, reviewState),
                ]);
                card.reviewSignature = reviewState.signature;
                changed = true;
            }
            }
        } catch (error) {
            log(LM_WARN, `book card reviews ${bookUid}: ${error.message}`);
        }

        this.checkLibraryAssetState(generation, db);
        if (changed)
            //параллельное открытие той же карточки не должно прочитать недописанный файл
            await writeFileAtomic(cardFile, JSON.stringify(card));
        else
            await utils.touchFile(cardFile);

        await this.applyPreparedBookSizesToRows([book]);
        const overrides = await this.readingListStore.getMetadataOverrides();
        this.checkLibraryAssetState(generation, db);
        this.applyMetadataOverrideToBook(book, overrides);
        //после карточки, чтобы не читать архив книги одновременно с ней
        if (!lazyExtras) this.prepareBookInBackground(bookUid);

        return {bookInfo: {
            book,
            cover: '',
            fb2: card.fb2,
            contents: card.contents,
            annotationMeta: card.annotationMeta,
            galleryCount: Math.min(card.imageCount, bookGalleryLimit),
            reviews: lazyExtras ? [] : card.reviews || [],
            libraryRating: lazyExtras ? null : card.libraryRating || null,
            reviewsDeferred: lazyExtras,
        }};
    }

    async getBookReviewDetails(bookUid, onProgress = null) {
        const generation = this.libraryAssetGeneration;
        const loads = this.bookReviewLoads || (this.bookReviewLoads = new Map());
        const loadKey = JSON.stringify([generation,bookUid]);
        if (!loads.has(loadKey)) loads.set(loadKey,{progress:new (require('./LoadProgress').LoadProgress)(),users:0});
        const load = loads.get(loadKey); load.users++;
        const unsubscribe = load.progress.subscribe(onProgress);
        try {
        // Reuse the pending-work coalescer, but never retain completed reviews in
        // RAM. The disk cache is invalidated by source/review archive signatures.
        const result = await this.runForeground(() => this.shareBookJob('reviews', [bookUid], async() => {
            const db = this.db, generation = this.libraryAssetGeneration;
            load.progress.update('reviews',{phase:'Проверка кэша отзывов',done:0,total:null});
            const rows = await require('./CatalogueRows').byUids(db,bookUid);
            if (!rows.length) throw new Error('404 Файл не найден');
            const book = rows[0], state = await this.getReviewArchiveState(book.sourceLibDir,
                progress => load.progress.update('ratings',progress));
            const dbConfig = await this.dbConfig();
            const key = utils.getBufHash(JSON.stringify([bookUid, book._recordHash, dbConfig.inpxHash,
                book.folder, book.file, book.ext, state.signature]), 'sha256', 'hex');
            const file = path.join(this.config.bookDir, `${key}.reviews.json`);
            let details = await fs.readJson(file).catch(() => null);
            if (!details) {
                const [reviews, libraryRating] = await Promise.all([
                    this.getBookReviews(book,state,progress => load.progress.update('reviews',progress)),
                    this.getBookLibraryRating(book,state,progress => load.progress.update('ratings',progress)),
                ]);
                details = {reviews, libraryRating};
                this.checkLibraryAssetState(generation, db);
                await writeFileAtomic(file, JSON.stringify(details));
            } else await utils.touchFile(file);
            this.checkLibraryAssetState(generation, db);
            return {bookInfo:{book, ...details}};
        }));
        return {reviews:result.bookInfo.reviews, libraryRating:result.bookInfo.libraryRating};
        } finally {
            unsubscribe();
            if (!--load.users) {load.progress.close(); if (loads.get(loadKey) === load) loads.delete(loadKey);}
        }
    }

    async readBookCardFb2(book) {
        const extractedFile = await this.extractBook(book.folder, `${book.file}.${book.ext}`, book.sourceLibDir);
        try {
            const data = this.fb2Helper.checkEncoding(await this.fb2Helper.decompressIfNeeded(await fs.readFile(extractedFile)));
            const parser = new Fb2Parser();
            parser.fromString(data.toString(), {lowerCase: true});

            //в репаках FLibrary иллюстраций в FB2 нет, считаем ссылки на них в тексте
            const coverId = this.getFb2CoverId(parser);
            const hrefAttr = `${parser.xlinkNS}:href`;
            const binaryIds = new Set();
            for (const node of parser.$$array('/binary')) {
                const attrs = node.attrs() || {};
                if (attrs.id && attrs.id !== coverId && String(attrs['content-type'] || '').toLowerCase().startsWith('image/'))
                    binaryIds.add(attrs.id);
            }
            const refIds = new Set();
            for (const body of parser.$$array('/body')) {
                body.eachDeepSelf((node) => {
                    const attrs = (node.name === 'image' ? node.attrs() : null);//Map
                    const href = (attrs ? String(attrs.get(hrefAttr) || '') : '');
                    if (href)
                        refIds.add(href.replace(/^#/, ''));
                });
            }

            const result = {
                contents: this.extractFb2Contents(parser),
                annotationMeta: this.extractFb2AnnotationMeta(parser),
                imageCount: binaryIds.size || refIds.size,
            };
            if (!result.annotationMeta.stats.images)
                result.annotationMeta.stats.images = result.imageCount;

            //клиенту и OPDS нужен только <description>
            parser.remove('body');
            parser.remove('binary');
            result.fb2 = parser.rawNodes;

            return result;
        } finally {
            await fs.remove(extractedFile);
        }
    }

    getFb2CoverId(parser) {
        const coverImage = parser.$$('/description/title-info/coverpage/image');
        const href = (coverImage.count ? String((coverImage.attrs() || {})[`${parser.xlinkNS}:href`] || '') : '');
        return href.replace(/^#/, '');
    }

    // Ограниченное превью без полной подготовки документа для читалки.
    async getBookPreview(bookUid, restriction = null) {
        if (profileGenreFilter.isActive(restriction))
            await this.assertBookAllowedForFilter(bookUid, restriction);
        if(!this.bookPreview)this.bookPreview=new (require('./BookPreview'))(this);
        return await this.bookPreview.read(bookUid);
    }

    async getBookGallery(bookUid, restriction = null) {
        if (profileGenreFilter.isActive(restriction))
            await this.assertBookAllowedForFilter(bookUid, restriction);
        if (!this.bookGallery) this.bookGallery = new (require('./BookGallery'))(this);
        return await this.bookGallery.read(bookUid);
    }

    // Opt-in startup warmup; large collections keep lazy, bounded indexes by default.
    warmReviewIndexes() {
        if (this.config.reviewWarmupEnabled !== true) return Promise.resolve();
        const dirs = new Set([this.config.libDir, ...getEnabledLibrarySources(this.config).map(source => source.libDir)].filter(Boolean));
        return resourceRuntime.withBackground(async() => {for (const dir of dirs) {
            try {
                const state = await this.getReviewArchiveState(dir);
                await this.withReviewAssets(state, async() => {
                    await this.ensureReviewIndex(dir, state);
                    await this.ensureLibraryRatings(state);
                });
                log(`Review index ready: ${dir}`);
            } catch (error) {
                log(LM_WARN, `review index ${dir}: ${error.message}`);
            }
        }}).then(async result => {
            if (this.dbSearcher?.ratingIndex) await this.dbSearcher.ratingIndex.load();
            return result;
        }).catch(error => log(LM_WARN, `rating index: ${error.message}`));
    }

    async getInpxFile(params) {
        let data = null;
        if (params.inpxFileHash && this.inpxFileHash && params.inpxFileHash === this.inpxFileHash) {
            data = false;
        }

        if (data === null)
            data = await fs.readFile(this.config.inpxFile, 'base64');

        return {data};
    }

    logServerStats() {
        try {
            const memUsage = process.memoryUsage().rss/(1024*1024);//Mb
            let loadAvg = os.loadavg();
            loadAvg = loadAvg.map(v => v.toFixed(2));

            log(`Server stats [ memUsage: ${memUsage.toFixed(2)}MB, loadAvg: (${loadAvg.join(', ')}) ]`);
        } catch (e) {
            log(LM_ERR, e.message);
        }
    }
    
    async periodicLogServerStats() {
        if (!this.config.logServerStats)
            return;

        while (1) {// eslint-disable-line
            this.logServerStats();
            await utils.sleep(60*1000);
        }
    }

    async cleanDir(config) {
        const {dir} = config;
        const maxSize = cleanDirMaxSize(config.maxSize);
        const targetRatio = cleanDirTargetRatio(config.targetRatio);
        const targetSize = (maxSize === null ? null : cleanDirTargetSize(maxSize, config.targetSize, targetRatio));
        const result = {
            id: config.id || '',
            title: config.title || '',
            dir,
            maxSize,
            targetSize,
            targetRatio,
            forceTarget: config.forceTarget === true,
            exists: false,
            found: 0,
            removed: 0,
            size: 0,
            after: 0,
            overLimit: false,
        };
        if (!dir || maxSize === null)
            return result;

        const native = await directoryDiagnostics.rotateCache(dir,maxSize,targetSize,result.forceTarget);
        if (native) {
            const {failed,failures,...summary} = native;
            for (const {name,error} of failures)
                log(LM_ERR, `clean dir ${dir}, remove ${path.join(dir,name)}: ${error}`);
            if (failed > failures.length)
                log(LM_ERR, `clean dir ${dir}, ${failed-failures.length} more removal errors`);
            return this.reportCacheRotation({...result,...summary});
        }
        if (!await fs.pathExists(dir))
            return result;

        result.exists = true;
        const list = await fs.readdir(dir);

        let size = 0;
        let files = [];
        //формируем список
        for (const filename of list) {
            const filePath = `${dir}/${filename}`;
            const stat = await fs.stat(filePath);
            if (!stat.isDirectory()) {
                size += stat.size;
                files.push({name: filePath, stat});
            }
        }

        files.sort((a, b) => a.stat.mtimeMs - b.stat.mtimeMs);

        const initialSize = size;
        result.found = files.length;
        result.size = initialSize;
        result.overLimit = initialSize > maxSize;
        let i = 0;
        //удаляем
        while ((result.overLimit || result.forceTarget) && i < files.length && size > targetSize) {
            const file = files[i];
            const oldFile = file.name;
            try {
                await fs.remove(oldFile);
            } catch (e) {
                log(LM_ERR, `clean dir ${dir}, remove ${oldFile}: ${e.message}`);
            }
            size -= file.stat.size;
            i++;
        }

        result.removed = i;
        result.after = size;
        return this.reportCacheRotation(result);
    }

    reportCacheRotation(result) {
        if (result.removed) {
            const {dir,maxSize,targetSize,found,size,after,removed} = result;
            log(LM_WARN, `clean dir ${dir}, maxSize=${maxSize}, targetSize=${targetSize}, found ${found} files, total size=${size}, after=${after}`);
            log(LM_WARN, `removed ${removed} files`);
        }
        return result;
    }

    async periodicCleanDir() {
        try {
            for (const config of this.cacheDirConfig())
                await fs.ensureDir(config.dir);

            while (1) {// eslint-disable-line no-constant-condition
                const delay = this.cacheCleanNextScheduledDelay();
                if (delay === null) {
                    await utils.sleep(60*1000);
                } else if (delay <= 1000) {
                    await this.runCacheClean('плановая ротация');

                    await utils.sleep(60*1000);
                } else {
                    await utils.sleep(Math.min(delay, 60*1000));//интервал проверки не чаще 1 минуты
                }
            }
        } catch (e) {
            log(LM_FATAL, e.message);
            asyncExit.exit(1);
        }
    }

    async periodicCheckInpx() {
        const inpxCheckInterval = this.config.inpxCheckInterval;
        if (!inpxCheckInterval)
            return;

        while (1) {// eslint-disable-line no-constant-condition
            try {
                while (this.myState != ssNormal)
                    await utils.sleep(1000);
                const refresh = this.indexStartupCheck || this.indexRefresh;
                if (refresh) {
                    await refresh;
                } else {
                    if (this.remoteLib)
                        await this.remoteLib.downloadInpxFile();

                    const newInpxHash = await this.inpxHashCreator.getHash();
                    const dbConfig = await this.dbConfig();
                    if (newInpxHash !== dbConfig.inpxHash) {
                        log('inpx file: changes found, recreating DB');
                        await this.recreateDb();
                    }
                }
            } catch(e) {
                log(LM_ERR, `periodicCheckInpx: ${e.message}`);
            }

            await utils.sleep(inpxCheckInterval*60*1000);
        }
    }

    getShareLinksStore() {
        if (!this.shareLinksStore) {
            const ShareLinksStore = require('./ShareLinksStore');
            this.shareLinksStore = new ShareLinksStore(this.config.dataDir);
        }
        return this.shareLinksStore;
    }

    async listShareLinks(userId, token, includeAll = false) {
        const user = await this.personalLibraryUser(userId, token);
        const links = await this.getShareLinksStore().list(
            user.id,
            !!user.isAdmin,
            !!user.isAdmin && includeAll === true,
            this.config.rootPathStatic || ''
        );
        return {links};
    }

    async createShareLink(userId, token, payload = {}, restriction = null) {
        const user = await this.personalLibraryUser(userId, token);
        this.checkMyState();
        const kind = String(payload.kind || 'book').trim();
        const targetId = String(payload.targetId || '').trim();
        let defaultTitle = '';
        if (kind === 'book') {
            const book = await this.getBookRecordByUid(targetId);
            if (!book) throw new Error('Книга не найдена в каталоге');
            if (restriction && !profileGenreFilter.allowsBook(restriction, book)) {
                throw new Error(profileGenreFilter.RESTRICTED_BOOK_ERROR);
            }
            defaultTitle = String(book.title || 'Книга').trim();
        } else if (kind === 'shelf') {
            const detail = await this.getReadingList(user.id, targetId);
            defaultTitle = String(detail.list?.name || 'Полка').trim();
        } else {
            throw new Error('Укажите тип ссылки: book или shelf');
        }
        const link = await this.getShareLinksStore().create({
            ownerId: user.id,
            kind,
            targetId,
            title: String(payload.title || '').trim() || defaultTitle,
            ttlHours: payload.ttlHours,
            maxDownloads: payload.maxDownloads,
            prefix: this.config.rootPathStatic || '',
        });
        return {link};
    }

    async revokeShareLink(userId, token, linkId = '') {
        const user = await this.personalLibraryUser(userId, token);
        const revoked = await this.getShareLinksStore().revoke(user.id, !!user.isAdmin, linkId);
        return {revoked, linkId: String(linkId || '').trim()};
    }

    async periodicCheckNewRelease() {
        const checkReleaseLink = this.config.checkReleaseLink;
        if (!checkReleaseLink)
            return;
        const down = new FileDownloader(1024*1024);
        const channel = resolveReleaseChannel(this.config);
        const request = buildReleaseCheckRequest(checkReleaseLink, channel);
        if (!request)
            return;

        while (1) {// eslint-disable-line no-constant-condition
            try {
                let release = await down.load(request.url);
                release = JSON.parse(release.toString());
                const latestRelease = pickReleaseFromPayload(release, channel);

                if (latestRelease && compareReleaseVersions(latestRelease.tag_name, this.config.version) > 0) {
                    this.config.latestVersion = latestRelease.tag_name;
                    this.config.latestReleaseLink = latestRelease.html_url || this.config.latestReleaseLink;
                } else {
                    this.config.latestVersion = '';
                }
            } catch(e) {
                log(LM_ERR, `periodicCheckNewRelease: ${e.message}`);
            }

            await utils.sleep(checkReleaseInterval);
        }
    }
}

module.exports = WebWorker;


