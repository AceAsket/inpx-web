const path = require('path');
const pckg = require('../../package.json');

const execDir = path.resolve(__dirname, '..');
const MB = 1024*1024;

function sizeFromEnv(bytesName, mbName, fallback) {
    const bytes = parseInt(process.env[bytesName] || '', 10);
    if (Number.isFinite(bytes) && bytes >= 0)
        return bytes;

    const mb = parseInt(process.env[mbName] || '', 10);
    if (Number.isFinite(mb) && mb >= 0)
        return mb * MB;

    return fallback;
}

function numberFromEnv(name, fallback) {
    const value = parseFloat(process.env[name] || '');
    return (Number.isFinite(value) ? value : fallback);
}

const defaultBookCacheSize = sizeFromEnv('INPX_BOOK_CACHE_SIZE', 'INPX_BOOK_CACHE_SIZE_MB', 2048*MB);
const defaultCoverCacheSize = sizeFromEnv('INPX_COVER_CACHE_SIZE', 'INPX_COVER_CACHE_SIZE_MB', 512*MB);

module.exports = {
    branch: 'unknown',
    version: pckg.version,
    auditMaxBookBytes: Math.max(MB, sizeFromEnv('INPX_AUDIT_MAX_BOOK_BYTES','INPX_AUDIT_MAX_BOOK_MB',64 * MB)),
    isbnMaxBookBytes: Math.max(MB, sizeFromEnv('INPX_ISBN_MAX_BOOK_BYTES','INPX_ISBN_MAX_BOOK_MB',64 * MB)),
    reviewWarmupEnabled: process.env.INPX_REVIEWS_WARMUP === 'true',
    opdsFeedsFile: String(process.env.INPX_OPDS_FEEDS_FILE || '').trim(),
    kosyncEnabled: process.env.INPX_KOSYNC_ENABLED !== 'false',
    reviewIndexMaxEntries: Math.max(1, parseInt(process.env.INPX_REVIEW_INDEX_MAX_ENTRIES || '100000',10) || 100000),
    latestVersion: '',
    name: pckg.name,

    execDir,
    dataDir: '',
    tempDir: '',
    logDir: '',
    libDir: '',
    inpx: '',
    librarySources: [],
    inpxFilterFile: '',

    allowConfigRewrite: false,
    allowUnsafeFilter: false,
    accessPassword: '',
    accessTimeout: 0,
    extendedSearch: true,
    bookReadLink: '',
    loggingEnabled: true,
    logServerStats: false,
    logQueries: false,
    loginRateLimitEnabled: process.env.INPX_LOGIN_RATE_LIMIT_ENABLED !== 'false',
    loginRateLimitWindowMs: 15*60*1000,
    loginRateLimitMaxAttempts: 8,
    requireAuth: process.env.INPX_REQUIRE_AUTH === 'true',
    allowAnonymousAccess: process.env.INPX_ALLOW_ANONYMOUS_ACCESS !== 'false',
    proxyBindProfile: process.env.INPX_PROXY_BIND_PROFILE === 'true',
    authMode: String(process.env.INPX_AUTH_MODE || 'local').trim().toLowerCase(),
    trustProxy: process.env.INPX_TRUST_PROXY === 'true',
    proxyAuthHeader: process.env.INPX_PROXY_AUTH_HEADER || 'Remote-User',
    trustedProxyCidrs: String(process.env.INPX_TRUSTED_PROXY_CIDRS || '').split(',').map(item => item.trim()).filter(Boolean),
    authExemptHealth: process.env.INPX_AUTH_EXEMPT_HEALTH !== 'false',
    metricsEnabled: process.env.INPX_METRICS_ENABLED === 'true',
    metricsPath: process.env.INPX_METRICS_PATH || '/metrics',
    metricsToken: process.env.INPX_METRICS_TOKEN || '',
    metricsExemptAuth: process.env.INPX_METRICS_EXEMPT_AUTH === 'true',
    absEnabled: process.env.INPX_ABS_ENABLED === 'true',
    absToken: String(process.env.INPX_ABS_TOKEN || '').trim(),
    absPublicUrl: String(process.env.INPX_ABS_PUBLIC_URL || '').trim(),
    absMaxResults: numberFromEnv('INPX_ABS_MAX_RESULTS', 10),

    // Поправить в случае, если были критические изменения в DbCreator или InpxParser,
    // иначе будет рассинхронизация по кэшу между сервером и клиентом на уровне БД.
    dbVersion: '15',
    dbCacheSize: 5,
    dbCacheBudgetMb: numberFromEnv('INPX_DB_CACHE_BUDGET_MB', null),

    maxPayloadSize: 500,//in MB
    resourceProfile: null,
    resourceProfileDefault: 'auto',
    resourceCustomLimits: null,
    isbnThreads: null,
    wsMessageLimitMb: numberFromEnv('INPX_WS_MESSAGE_LIMIT_MB', 1),
    importLimitMb: numberFromEnv('INPX_IMPORT_LIMIT_MB', 16),
    backupUploadLimitMb: numberFromEnv('INPX_BACKUP_UPLOAD_LIMIT_MB', 32),
    backupExpandedLimitMb: numberFromEnv('INPX_BACKUP_EXPANDED_LIMIT_MB', 64),
    maxFilesDirSize: defaultBookCacheSize,//legacy alias for bookCacheSize
    bookCacheSize: defaultBookCacheSize,
    coverCacheSize: defaultCoverCacheSize,
    queryCacheEnabled: true,
    queryCacheMemSize: 50,
    queryCacheMemMb: numberFromEnv('INPX_QUERY_CACHE_MEM_MB', 32),
    queryCacheDiskSize: 500,
    queryCacheDiskMb: numberFromEnv('INPX_QUERY_CACHE_DISK_MB', 64),
    cacheCleanInterval: numberFromEnv('INPX_CACHE_CLEAN_INTERVAL_MINUTES', 24*60),//minutes
    cacheCleanSchedule: '0 0 * * *',
    cacheCleanTargetRatio: numberFromEnv('INPX_CACHE_CLEAN_TARGET_RATIO', 0.8),
    adminEventLogEnabled: true,
    adminEventLogSize: 300,
    inpxCheckInterval: 60,//minutes
    lowMemoryMode: process.env.INPX_LOW_MEMORY_MODE === 'true',
    fullOptimization: false,

    webConfigParams: ['name', 'version', 'latestVersion', 'branch', 'bookReadLink', 'dbVersion', 'extendedSearch', 'latestReleaseLink', 'rootPathStatic', 'conversionEnabled', 'conversionFormats', 'telegramShareEnabled', 'emailShareEnabled', 'onlineReaderEnabled', 'updateChannel', 'installMode', 'uiDefaults', 'discovery', 'librarySources'],

    allowRemoteLib: false,
    remoteLib: false,
    /*
    allowRemoteLib: true, // на сервере
    remoteLib: { // на клиенте
        accessPassword: '',
        url: 'wss://remoteInpxWeb.ru',
    },
    */

    server: {
        host: '0.0.0.0',
        port: '22380',
        root: '',
    },
    //opds: false,
    opds: {
        enabled: true,
        user: '',
        password: '',
        root: '/opds',
        listAnnotations: true,
        pageEntries: false,
        listAnnotationsTimeoutMs: require('../../shared/BookPreview').defaultListTimeoutMs,
        compatibility: process.env.INPX_OPDS_COMPATIBILITY === 'tolino' ? 'tolino' : 'standard',
    },

    latestReleaseLink: 'https://github.com/AceAsket/inpx-web/releases/latest',
    checkReleaseLink: 'https://api.github.com/repos/AceAsket/inpx-web/releases/latest',
    updateChannel: process.env.INPX_UPDATE_CHANNEL || 'auto',
    installMode: process.env.INPX_INSTALL_MODE || '',
    adminLogin: process.env.INPX_ADMIN_LOGIN || 'admin',
    adminPassword: process.env.INPX_ADMIN_PASSWORD || '',
    resetAdminPassword: process.env.INPX_RESET_ADMIN_PASSWORD === 'true',
    conversionEnabled: process.env.INPX_ENABLE_CONVERSION !== 'false',
    conversionConcurrency: null,
    conversionQueueLimit: 16,
    conversionTimeoutMs: 120000,
    conversionQueueTimeoutMs: 120000,
    conversionFormats: Array.from(new Set(String(process.env.INPX_CONVERSION_FORMATS || 'fb2,epub,epub3,kepub,kfx,azw3,azw8,pdf').split(',')
        .map(item => item.trim().toLowerCase()).filter(item => item && item !== 'mobi')
        .concat('mobi'))),
    mobiEnabled: true,
    kindlingPath: '',
    kindlingVersion: process.env.INPX_KINDLING_VERSION || 'v0.45.6',
    converterPaths: {},
    fb2cngArgs: [],
    fb2cngConfigPath: '',
    fb2cngVersion: process.env.INPX_FB2CNG_VERSION || 'v2.1.1',
    bookFilenameTemplate: process.env.INPX_BOOK_FILENAME_TEMPLATE || '',
    bookTitleTemplate: '',
    telegramShareEnabled: Boolean(process.env.TELEGRAM_BOT_TOKEN),
    telegramBotToken: process.env.TELEGRAM_BOT_TOKEN || '',
    telegramBotEnabled: process.env.INPX_TELEGRAM_BOT_ENABLED === 'true',
    telegramIpFamily: require('../../shared/TelegramNetwork').normalizeIpFamily(process.env.TELEGRAM_IP_FAMILY),
    ...require('../../shared/TelegramNetwork').proxyDefaults,
    ...require('../../shared/TelegramNetwork').environmentPatch(process.env),
    telegramChatId: process.env.TELEGRAM_CHAT_ID || '',
    telegramCaptionTemplate: process.env.TELEGRAM_CAPTION_TEMPLATE || '${AUTHOR} - ${TITLE}',
    emailShareEnabled: Boolean(process.env.SMTP_HOST),
    smtpHost: process.env.SMTP_HOST || '',
    smtpPort: parseInt(process.env.SMTP_PORT || '587', 10),
    smtpSecure: process.env.SMTP_SECURE === 'true',
    smtpUser: process.env.SMTP_USER || '',
    smtpPass: process.env.SMTP_PASS || '',
    emailFrom: process.env.EMAIL_FROM || process.env.SMTP_USER || '',
    emailTo: process.env.EMAIL_TO || '',
    onlineReaderEnabled: true,
    ttsEnabled: process.env.INPX_TTS_ENABLED === 'true',
    ttsProvider: String(process.env.INPX_TTS_PROVIDER || 'silero').trim().toLowerCase() || 'silero',
    ttsUrl: String(process.env.INPX_TTS_URL || '').trim(),
    ttsModel: String(
        process.env.INPX_TTS_MODEL
        || ((String(process.env.INPX_TTS_PROVIDER || 'silero').trim().toLowerCase() === 'openai') ? 'tts-1' : 'v5_6_ru'),
    ).trim(),
    ttsApiKey: String(process.env.INPX_TTS_API_KEY || '').trim(),
    ttsVoices: String(process.env.INPX_TTS_VOICES || '').trim(),
    ttsCacheSizeMb: numberFromEnv('INPX_TTS_CACHE_SIZE_MB', 4096),
    ttsTimeoutMs: numberFromEnv('INPX_TTS_TIMEOUT_MS', 3600000),
    discovery: {
        enabled: true,
        shelfLimit: parseInt(process.env.INPX_DISCOVERY_LIMIT || '8', 10) || 8,
        externalSource: String(process.env.INPX_DISCOVERY_EXTERNAL_SOURCE || 'none').trim().toLowerCase(),
        externalName: String(process.env.INPX_DISCOVERY_EXTERNAL_NAME || '').trim(),
        externalLimit: parseInt(process.env.INPX_DISCOVERY_EXTERNAL_LIMIT || '8', 10) || 8,
        externalUrl: String(process.env.INPX_DISCOVERY_EXTERNAL_URL || '').trim(),
        externalTtlMinutes: parseInt(process.env.INPX_DISCOVERY_EXTERNAL_TTL_MINUTES || '1440', 10) || 1440,
    },

    uiDefaults: {
        limit: 20,
        downloadAsZip: false,
        showCounts: true,
        showRates: true,
        showInfo: true,
        showGenres: true,
        bookCardView: 'cards',
        showDates: false,
        showDeleted: false,
        abCacheEnabled: true,
        langDefault: '',
        showJson: false,
        showNewReleaseAvailable: true,
        darkTheme: false,
    },
};

