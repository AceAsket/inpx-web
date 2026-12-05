const nativeJxl = require('./core/NativeJxl');
if (process.argv[2] === nativeJxl.workerFlag) {
    void nativeJxl.runWorker(process.argv.slice(3));
    return;
}

const fs = require('fs-extra');
const path = require('path');
const os = require('os');

const express = require('express');
const http = require('http');

const utils = require('./core/utils');
const {resolveLibrarySources} = require('./core/LibrarySources');

const ayncExit = new (require('./core/AsyncExit'))();

let log;
let config;
let argv;
let branch = '';
const argvStrings = ['host', 'port', 'config', 'data-dir', 'app-dir', 'lib-dir', 'inpx', 'library-sources', 'admin-login', 'admin-password'];

function applyEnvSecurityOverrides(targetConfig) {
    Object.assign(targetConfig,require('../shared/TelegramNetwork').environmentPatch(process.env));
    if (Object.prototype.hasOwnProperty.call(process.env, 'TELEGRAM_IP_FAMILY'))
        targetConfig.telegramIpFamily = require('../shared/TelegramNetwork').normalizeIpFamily(process.env.TELEGRAM_IP_FAMILY);
    targetConfig.reviewWarmupEnabled = process.env.INPX_REVIEWS_WARMUP === 'true';
    targetConfig.reviewIndexMaxEntries = Math.max(1, parseInt(process.env.INPX_REVIEW_INDEX_MAX_ENTRIES || '100000',10) || 100000);
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_LOW_MEMORY_MODE'))
        targetConfig.lowMemoryMode = process.env.INPX_LOW_MEMORY_MODE === 'true';
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_ENABLE_CONVERSION'))
        targetConfig.conversionEnabled = process.env.INPX_ENABLE_CONVERSION !== 'false';
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_CONVERSION_FORMATS')) {
        const formats = process.env.INPX_CONVERSION_FORMATS.split(',').map(value => value.trim().toLowerCase())
            .filter(value => value && value !== 'mobi');
        formats.push('mobi');
        targetConfig.conversionFormats = [...new Set(formats)];
    }
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_OPDS_COMPATIBILITY')) {
        const compatibility = process.env.INPX_OPDS_COMPATIBILITY;
        if (!['standard', 'tolino'].includes(compatibility)) throw new Error('INPX_OPDS_COMPATIBILITY: standard или tolino');
        targetConfig.opds = {...targetConfig.opds, compatibility};
    }
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_ALLOW_ANONYMOUS_ACCESS'))
        targetConfig.allowAnonymousAccess = process.env.INPX_ALLOW_ANONYMOUS_ACCESS !== 'false';
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_PROXY_BIND_PROFILE'))
        targetConfig.proxyBindProfile = process.env.INPX_PROXY_BIND_PROFILE === 'true';
    for (const [field, variable] of Object.entries({
        wsMessageLimitMb: 'INPX_WS_MESSAGE_LIMIT_MB',
        importLimitMb: 'INPX_IMPORT_LIMIT_MB',
        backupUploadLimitMb: 'INPX_BACKUP_UPLOAD_LIMIT_MB',
        backupExpandedLimitMb: 'INPX_BACKUP_EXPANDED_LIMIT_MB',
        conversionQueueLimit: 'INPX_CONVERSION_QUEUE_LIMIT',
        conversionTimeoutMs: 'INPX_CONVERSION_TIMEOUT_MS',
        conversionQueueTimeoutMs: 'INPX_CONVERSION_QUEUE_TIMEOUT_MS',
    })) {
        if (Object.prototype.hasOwnProperty.call(process.env, variable))
            targetConfig[field] = Number(process.env[variable]);
    }
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_REQUIRE_AUTH'))
        targetConfig.requireAuth = process.env.INPX_REQUIRE_AUTH === 'true';
    if (process.env.INPX_AUTH_MODE)
        targetConfig.authMode = String(process.env.INPX_AUTH_MODE || '').trim().toLowerCase();
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_TRUST_PROXY'))
        targetConfig.trustProxy = process.env.INPX_TRUST_PROXY === 'true';
    if (process.env.INPX_PROXY_AUTH_HEADER)
        targetConfig.proxyAuthHeader = process.env.INPX_PROXY_AUTH_HEADER;
    if (process.env.INPX_TRUSTED_PROXY_CIDRS)
        targetConfig.trustedProxyCidrs = String(process.env.INPX_TRUSTED_PROXY_CIDRS || '').split(',').map(item => item.trim()).filter(Boolean);
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_AUTH_EXEMPT_HEALTH'))
        targetConfig.authExemptHealth = process.env.INPX_AUTH_EXEMPT_HEALTH !== 'false';
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_METRICS_ENABLED'))
        targetConfig.metricsEnabled = process.env.INPX_METRICS_ENABLED === 'true';
    if (process.env.INPX_METRICS_PATH)
        targetConfig.metricsPath = process.env.INPX_METRICS_PATH;
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_METRICS_TOKEN'))
        targetConfig.metricsToken = process.env.INPX_METRICS_TOKEN || '';
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_METRICS_EXEMPT_AUTH'))
        targetConfig.metricsExemptAuth = process.env.INPX_METRICS_EXEMPT_AUTH === 'true';
    if (Object.prototype.hasOwnProperty.call(process.env, 'INPX_LOGIN_RATE_LIMIT_ENABLED'))
        targetConfig.loginRateLimitEnabled = process.env.INPX_LOGIN_RATE_LIMIT_ENABLED !== 'false';
}

function applyEnvLibraryOverrides(targetConfig, argv = {}) {
    if (!argv['lib-dir'] && process.env.LIBDIR)
        targetConfig.libDir = process.env.LIBDIR;
    if (!argv.inpx && process.env.INPX)
        targetConfig.inpx = process.env.INPX;
}

function showHelp(defaultConfig) {
    console.log(utils.versionText(defaultConfig));
    console.log(
`Usage: ${defaultConfig.name} [options]

Options:
  --help               Print ${defaultConfig.name} command line options
  --host=<ip>          Set web server host, default: ${defaultConfig.server.host}
  --port=<port>        Set web server port, default: ${defaultConfig.server.port}
  --config=<filepath>  Set config filename, default: <dataDir>/config.json
  --data-dir=<dirpath> (or --app-dir) Set application working directory, default: <execDir>/.${defaultConfig.name}
  --lib-dir=<dirpath>  Set library directory, default: the same as ${defaultConfig.name} executable's
  --inpx=<filepath>    Set INPX collection file, default: the one that found in library dir
  --library-sources=<json> Set multiple INPX sources, JSON array or "name|inpx|libDir;..."
  --admin-login=<str>  Set admin profile login, default: ${defaultConfig.adminLogin}
  --admin-password=<str> Set admin profile password, default: random, printed to the log on first start
  --reset-admin-password Force reset of admin login/password on start
  --recreate           Force recreation of the search database on start
  --unsafe-filter      Use filter config at your own risk
`
    );
}

async function init() {
    argv = require('minimist')(process.argv.slice(2), {string: argvStrings});
    const argvDataDir = argv['data-dir'] || argv['app-dir'];
    const configFile = argv['config'];

    //config
    const configManager = new (require('./config'))();//singleton
    await configManager.init(argvDataDir, configFile);
    const defaultConfig = configManager.config;

    await configManager.load();
    config = configManager.config;
    applyEnvSecurityOverrides(config);
    applyEnvLibraryOverrides(config, argv);
    require('./core/BookConverter').configure(config);
    branch = config.branch;

    //dirs
    config.dataDir = config.dataDir || argvDataDir || `${config.execDir}/.${config.name}`;
    await fs.ensureDir(config.dataDir);
    // Expand Windows 8.3 aliases before JembaDb watches its lock directory.
    // Node 24's fs.watch can abort the process for paths containing RUNNER~1 etc.
    if (process.platform === 'win32')
        config.dataDir = await require('util').promisify(require('fs').realpath.native)(config.dataDir);
    config.tempDir = config.tempDir || `${config.dataDir}/tmp`;
    if (config.tempDir === '${OS}')
        config.tempDir = `${os.tmpdir()}/${config.name}`

    config.logDir = config.logDir || `${config.dataDir}/log`;    
    config.publicDir = `${config.dataDir}/public`;
    config.publicFilesDir = `${config.dataDir}/public-files`;
    config.rootPathStatic = config.server.root || '';
    config.bookPathStatic = `${config.rootPathStatic}/book`;
    Object.assign(config, require('./core/BookAssets').cacheDirectories(config.publicFilesDir));

    configManager.config = config;

    await fs.ensureDir(config.bookDir);
    await fs.ensureDir(config.coverDir);
    await fs.ensureDir(config.tempDir);
    await fs.emptyDir(config.tempDir);

    //logger
    const appLogger = new (require('./core/AppLogger'))();//singleton
    await appLogger.init(config);
    log = appLogger.log;

    //cli
    if (argv.help) {
        showHelp(defaultConfig);
        ayncExit.exit(0);
    } else {
        log(utils.versionText(config));
        log('Initializing');
    }

    if (argv.host) {
        config.server.host = argv.host;
    }

    if (argv.port) {
        config.server.port = argv.port;
    }

    if (argv['admin-login']) {
        config.adminLogin = argv['admin-login'];
    }

    if (Object.prototype.hasOwnProperty.call(argv, 'admin-password')) {
        config.adminPassword = String(argv['admin-password'] || '');
    }

    if (argv['reset-admin-password']) {
        config.resetAdminPassword = true;
    }

    if (config.remoteLib) config.inpxFile = `${config.dataDir}/remote.inpx`;
    await resolveLibrarySources(config, argv);
    if (config.remoteLib) {
        const RemoteLib = require('./core/RemoteLib');//singleton
        const remoteLib = new RemoteLib(config);
        await remoteLib.downloadInpxFile();
    }

    config.recreateDb = argv.recreate || false;
    config.inpxFilterFile = config.inpxFilterFile || `${path.dirname(config.configFile)}/filter.json`;
    config.allowUnsafeFilter = argv['unsafe-filter'] || config.allowUnsafeFilter || false;

    //web app
    if (branch !== 'development') {
        const createWebApp = require('./createWebApp');
        await createWebApp(config);
    }

    //log dirs
    for (const prop of ['configFile', 'dataDir', 'tempDir', 'logDir']) {
        log(`${prop}: ${config[prop]}`);
    }

    if (await fs.pathExists(config.inpxFilterFile))
        log(`inpxFilterFile: ${config.inpxFilterFile}`)
}

function logQueries(app) {
    const {readerBackgroundLogUrl} = require('./core/ReaderAssets');
    app.use(function(req, res, next) {
        const start = Date.now();
        const body = require('./core/SensitiveLog').redact(req.body);
        log(`${req.method} ${readerBackgroundLogUrl(req.originalUrl)} ${utils.cutString(body)}`);
        //log(`${JSON.stringify(req.headers, null, 2)}`)
        res.once('finish', () => {
            log(`${Date.now() - start}ms`);
        });
        next();
    });
}

async function main() {
    const log = new (require('./core/AppLogger'))().log;//singleton
    const journal = require('./core/ReaderProgressJournal');
    const closeJournal = journal.startRustJournal(require('node:path').join(config.dataDir,journal.fileName));
    if (closeJournal) ayncExit.addAfter(closeJournal);
    const closeArchive = require('./core/RustBackupZip').start();
    if (closeArchive) ayncExit.addAfter(closeArchive);
    const closeBookArchive = require('./core/RustBookArchive').start();
    if (closeBookArchive) ayncExit.addAfter(closeBookArchive);
    const closeBookCache = require('./core/RustBookCache').start();
    if (closeBookCache) ayncExit.addAfter(closeBookCache);
    const closeDirectoryDiagnostics = require('./core/DirectoryDiagnostics').start({lazy:!config.metricsEnabled});
    if (closeDirectoryDiagnostics) ayncExit.addAfter(closeDirectoryDiagnostics);
    const closeKoSync = require('./core/RustKoSync').start();
    if (closeKoSync) ayncExit.addAfter(closeKoSync);
    const closeBatchArchive = require('./core/RustBatchArchive').start();
    if (closeBatchArchive) ayncExit.addAfter(closeBatchArchive);

    //server
    const app = express();
    // First, so every request is logged, not only unmatched ones.
    // The development build has its own request logger.
    if (config.logQueries && branch !== 'development')
        logQueries(app);
    const security = new (require('./core/Security'))(config);
    await security.init();
    if (config.trustProxy)
        app.set('trust proxy', (address) => security.isTrustedProxyAddress(address));
    app.use(security.middleware());
    app.use(security.requiredAuthMiddleware());

    const server = http.createServer(app);
    const maxWebSocketPayload = require('./core/RequestLimits').transportLimit(config);
    const wss = require('./core/WebSocketListener').attach(server,{
        maxPayload:maxWebSocketPayload,
        verify:req => security.verifyWebSocket(req),
    });

    let devModule = undefined;
    if (branch == 'development') {
        const devFileName = './dev.js'; //require ignored by pkg -50Mb executable size
        devModule = require(devFileName);
        devModule.webpackDevMiddleware(app);
    }

    if (devModule)
        devModule.logQueries(app);

    const readingListStore = new (require('./core/ReadingListStore'))(config);
    await readingListStore.initialize();
    new (require('./core/WebWorker'))(config, readingListStore, {deferIndexBoot: true});
    const opds = require('./core/opds');
    opds(app, config, security, readingListStore);

    const rustPrograms = require('./core/RustPrograms');
    const nativeLibraryAccess = !!(rustPrograms.executable('server') && rustPrograms.executable('catalog'));
    const webAccess = new (require('./core/WebAccess'))(config,security.nativeAuth,nativeLibraryAccess);
    const libraryAccess = await webAccess.init();

    const { WebSocketController } = require('./controllers');
    const webSocketController = new WebSocketController(wss, webAccess, config, security, readingListStore, {deferIndexBoot: true});
    require('./core/ProfileWebLogin').register(app, config, webSocketController.webWorker, security, webAccess, webSocketController.profileAccess);
    const {ServerActivity} = require('./core/ServerActivity');
    webSocketController.webWorker.serverActivity = new ServerActivity(config, security.secret, log);
    await readingListStore.warnIfDefaultAdminPassword()
        .catch(e => log(LM_WARN, `Cannot check the admin password: ${e.message}`));

    require('./core/AudiobookshelfProvider').init(app, config, webSocketController.webWorker, security);
    require('./core/KoSync').register(app, config, webSocketController.webWorker, security);

    const initHealthRoutes = require('./core/HealthRoutes');
    initHealthRoutes(app, config, webSocketController.webWorker, security, webSocketController);

    require('./controllers/EbookController').register(app,config,webSocketController.webWorker,security,webAccess);

    const initStatic = require('./static');
    initStatic(app, config, webSocketController.webWorker, security);

    if (devModule) {
        devModule.logErrors(app);
    } else {
        app.use(function(err, req, res, next) {// eslint-disable-line no-unused-vars
            log(LM_ERR, err.stack);
            res.sendStatus(500);
        });
    }

    const ready = port => {
        config.server.ready = true;
        log(`Server accessible at http://127.0.0.1:${port} (listening on ${config.server.host}:${port})`);
    };
    const transport = await require('./core/RustHttpServer').start(server,config,{
        health:!devModule,
        assets:!devModule,
        websocket:{maxPayload:maxWebSocketPayload,textOnly:true},
        websocketRequests:true,
        libraryAccess,
        bindLibraryAccess:libraryAccess ? transport=>webAccess.bindNative(transport) : undefined,
        bindProfileSessions:transport=>{webSocketController.webWorker.profileTransport = transport;},
        requestAccess:()=>security.requestAccessPolicy(),
        onWebSocketRejected:(reason,peer)=>security.logNativeWebSocketRejection(reason,peer),
        onFailure(error) {
            log(LM_FATAL,error.message);
            ayncExit.exit(1);
        },
    });
    if (transport) {
        ayncExit.add(()=>transport.stop());
        ready(transport.port);
    } else {
        server.listen(config.server.port,config.server.host,()=>ready(server.address().port));
    }
    webSocketController.webWorker.startIndexBoot();
}

(async() => {
    try {
        const closeCredentials = require('./core/RustCredentials').start();
        if (closeCredentials) ayncExit.addAfter(closeCredentials);
        await init();
        await main();
    } catch (e) {
        const mes = (branch == 'development' ? e.stack : e.message);
        if (log)
            log(LM_FATAL, mes);
        else
            console.error(mes);

        ayncExit.exit(1);
    }
})();
