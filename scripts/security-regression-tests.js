const assert = require('assert');
const fs = require('fs-extra');
const path = require('path');
const os = require('os');
const http = require('http');
const {promisify} = require('util');
const execFile = promisify(require('child_process').execFile);
const SecretStore = require('../server/core/SecretStore');
const ReadingListStore = require('../server/core/ReadingListStore');
const Security = require('../server/core/Security');
const FileDownloader = require('../server/core/FileDownloader');
const lifetime = require('../server/core/SessionLifetime');

async function testWebSocketOriginUsesTrustedProxyPairs() {
    const security = new Security({trustProxy:true, trustedProxyCidrs:['192.0.2.7/32']});
    const request = {headers:{host:'backend.example.test','x-forwarded-host':'library.example.test',
        'x-forwarded-proto':'https',origin:'https://library.example.test'},socket:{remoteAddress:'192.0.2.7'}};
    assert.equal(security.isSameOrigin(request), true);
    const chain = {...request, headers:{...request.headers, 'x-forwarded-host':'old.example.test, library.example.test',
        'x-forwarded-proto':'http, https'}};
    assert.equal(security.isSameOrigin(chain), true);
    assert.equal(security.forwardedProto(chain), 'https');
    assert.match(security.cookieOptions(request), /\bSecure\b/);
    const customPort = {...request, headers:{...request.headers, 'x-forwarded-host':'library.example.test:8443', origin:'https://library.example.test:8443'}};
    assert.equal(security.isSameOrigin(customPort), true);
    assert.equal(security.isSameOrigin({...customPort,headers:{...customPort.headers,'x-forwarded-host':'library.example.test'}}), false);
    assert.equal(security.isSameOrigin({...request,headers:{...request.headers,origin:'https://backend.example.test'}}), false);
    assert.equal(security.isSameOrigin({...request,socket:{remoteAddress:'192.0.2.8'}}), false);
    assert.equal(security.isSameOrigin({...request,headers:{host:'backend.example.test',origin:'http://backend.example.test'}}), true);
}

async function testWebSocketConnectionReportsFailuresWithoutNativeMessage() {
    const {EventEmitter} = require('events');
    const WebSocketConnection = require('../server/core/WebSocketConnection');
    class Socket extends EventEmitter {
        constructor() {
            super();
            queueMicrotask(() => this.emit('error', {}));
        }

        terminate() {}
    }
    class TestConnection extends WebSocketConnection {
        periodicClean() {}
    }
    const connection = new TestConnection('ws://fixture.invalid', 0.05);
    connection.WebSocket = Socket;
    try {
        await assert.rejects(connection.send({action:'get-config'}), /по WebSocket/);
        assert.equal(connection.connecting, false);
    } finally {
        connection.close();
    }
}

async function testWebSocketRecoversFromSilentConnectionWithoutCancellingOtherRequests() {
    const {EventEmitter} = require('events');
    const WebSocketConnection = require('../server/core/WebSocketConnection');
    class Socket extends EventEmitter {
        static OPEN = 1;
        constructor() {
            super();
            this.readyState = Socket.OPEN;
            queueMicrotask(() => this.emit('open'));
        }
        terminate() { this.readyState = 3; }
        send(raw) {
            const {requestId, action} = JSON.parse(raw);
            if (action !== 'no-ack') {
                queueMicrotask(() => this.emit('message', JSON.stringify({requestId, _rok:1})));
            }
        }
    }
    class Connection extends WebSocketConnection {
        periodicClean() {}
    }
    const connection = new Connection('ws://fixture.invalid');
    connection.WebSocket = Socket;
    try {
        const id = await connection.send({action:'get-book-preview'});
        const first = connection.ws;
        const lost = assert.rejects(connection.message(id, 1), {code:'WS_SILENT'});
        connection.expireMessages(Date.now() + 2000);
        await lost;
        assert(!connection.isOpen);
        const current = await connection.send({action:'get-admin-dashboard'});
        const fresh = connection.ws;
        assert.notEqual(fresh, first);
        const answer = connection.message(current, 60);
        first.emit('close');
        first.emit('message', JSON.stringify({requestId:current, stale:true}));
        const slow = assert.rejects(connection.message(45, 1), /ожидания/);
        connection.expireMessages(Date.now() + 2000);
        await slow;
        assert(connection.isOpen);
        fresh.emit('message', JSON.stringify({requestId:current, ok:true}));
        assert.deepEqual(await answer, {requestId:current, ok:true});
        const missing = assert.rejects(connection.send({action:'no-ack'}, 1), {code:'WS_SILENT'});
        await new Promise(resolve => setImmediate(resolve));
        connection.expireMessages(Date.now() + 2000);
        await missing;
        assert(!connection.isOpen);
        const next = await connection.send({action:'bookSearch'});
        const interrupted = assert.rejects(connection.message(next, 60), /WebSocket/);
        connection.ws.emit('close');
        await interrupted;
        assert.equal(connection.listeners.length, 0);
    } finally { connection.close(); }
}

async function testWebSocketConnectionOpenDoesNotPoisonOnThrowOrAbort() {
    const {EventEmitter} = require('events');
    const WebSocketConnection = require('../server/core/WebSocketConnection');
    class TestConnection extends WebSocketConnection {
        periodicClean() {}
    }
    class HangingSocket extends EventEmitter {
        constructor() {
            super();
            this.readyState = 0;
            this.terminated = false;
        }
        terminate() { this.terminated = true; }
    }
    class OpeningSocket extends EventEmitter {
        constructor() {
            super();
            this.readyState = 0;
            queueMicrotask(() => {
                this.readyState = OpeningSocket.OPEN;
                this.emit('open');
            });
        }
        terminate() { this.readyState = 3; }
    }
    OpeningSocket.OPEN = 1;

    const connection = new TestConnection('ws://fixture.invalid', 5);
    try {
        connection.WebSocket = function() { throw new SyntaxError('invalid ws url'); };
        await assert.rejects(connection._open(), /invalid ws url/);
        assert.equal(connection.connecting, false);
        assert.equal(connection._openPromise, null);

        connection.WebSocket = HangingSocket;
        const pendingTerminate = connection._open();
        assert.equal(connection.connecting, true);
        const hanging = connection.ws;
        connection.terminate();
        await assert.rejects(pendingTerminate, /по WebSocket/);
        assert.equal(hanging.terminated, true);
        assert.equal(connection.connecting, false);
        assert.equal(connection._openPromise, null);

        connection.WebSocket = OpeningSocket;
        const opened = await connection._open();
        assert.equal(opened.readyState, OpeningSocket.OPEN);
        assert.equal(connection.connecting, false);
        assert.equal(connection._openPromise, null);
        connection.terminate();

        connection.WebSocket = HangingSocket;
        const pendingClose = connection._open();
        connection.close();
        await assert.rejects(pendingClose, /по WebSocket/);
        assert.equal(connection.closed, true);
        assert.equal(connection.connecting, false);
        assert.equal(connection._openPromise, null);
        await assert.rejects(connection._open(), /уничтожен/);
    } finally {
        connection.close();
    }
}

async function testLoginRateReservesAttemptsDuringCredentialVerification() {
    const security = new Security({loginRateLimitMaxAttempts:1});
    const request = {headers:{},socket:{remoteAddress:'192.0.2.7'}};
    const gate = Promise.withResolvers();
    const pending = security.withLoginAttempt(request,'profile',() => gate.promise);
    try {
        await assert.rejects(security.withLoginAttempt(request,'profile',() => true), {code:'INPX_LOGIN_RATE_LIMIT', retryAfter:1});
        assert.equal(await security.withLoginAttempt(request,'opds',() => true), true);
    } finally {
        gate.resolve(true);
        await pending;
    }
    await assert.rejects(security.withLoginAttempt(request,'profile',() => {throw new Error('Store temporarily unavailable');}), /unavailable/);
    assert.equal(await security.withLoginAttempt(request,'profile',() => true), true);
    const invalid = Object.assign(new Error('Invalid credentials'), {code:'INPX_INVALID_PROFILE_CREDENTIALS'});
    await assert.rejects(security.withLoginAttempt(request,'profile',() => {throw invalid;}), invalid);
    await assert.rejects(security.withLoginAttempt(request,'profile',() => true), {code:'INPX_LOGIN_RATE_LIMIT'});
}

async function testLibraryAccessChallengesExpireAndPromoteOnlyOnUse() {
    const WebAccess = require('../server/core/WebAccess');
    const {lifetime} = require('../server/core/WebAccessChallenges');
    const access = new WebAccess({accessPassword:'library-fixture',accessTimeout:0});
    access.store = {apply:async()=>{},close:async()=>{}};
    const client = '192.0.2.7';
    try {
        const salts = Array.from({length:16}, () => access.newToken(client));
        assert.throws(() => access.newToken(client), {code:'INPX_LOGIN_RATE_LIMIT'});
        assert.equal(access.sessions.size, 0);
        const token = salt => require('../server/core/utils').getBufHash(access.config.accessPassword + salt,'sha256','hex');
        assert.equal(await access.hasAccess(token(salts[0])), true);
        assert.equal(access.sessions.size, 1);
        assert.equal(access.pendingChallenges.size, 15);
        assert.doesNotThrow(() => access.newToken(client));
        const clock = Date.now;
        const expiredAt = clock()+lifetime+1000;
        Date.now = () => expiredAt;
        try {
            assert.equal(await access.hasAccess(token(salts[1])), false);
            assert.doesNotThrow(() => access.newToken(client));
            assert.equal(access.pendingChallenges.size, 1);
            for (let i=1;i<16;i++) access.newToken(client);
            assert.throws(() => access.newToken(client), {code:'INPX_LOGIN_RATE_LIMIT'});
        } finally {Date.now = clock;}
        assert.equal(await access.hasAccess(token(salts[0])), true);
    } finally {await access.closeDb();}
}

async function temporary(fn) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-security-test-'));
    try {
        return await fn(dir);
    } finally {
        await fs.remove(dir);
    }
}

async function testConcurrentSecretKeyCreation() {
    await temporary(async(dir) => {
        const values = await Promise.all(Array.from({length: 16}, (_, i) => new SecretStore({dataDir: dir}).encrypt(`value-${i}`)));
        for (let i = 0; i < values.length; i++)
            assert.strictEqual(await new SecretStore({dataDir: dir}).decrypt(values[i]), `value-${i}`);

        const multiDir = path.join(dir, 'multiprocess');
        const modulePath = require.resolve('../server/core/SecretStore');
        const source = `new (require(process.argv[1]))({dataDir:process.argv[2]}).encrypt(process.argv[3]).then(v=>process.stdout.write(v)).catch(e=>{console.error(e);process.exitCode=1;});`;
        const children = await Promise.all(Array.from({length: 8}, (_, i) => execFile(process.execPath, ['-e', source, modulePath, multiDir, `child-${i}`])));
        for (let i = 0; i < children.length; i++)
            assert.strictEqual(await new SecretStore({dataDir: multiDir}).decrypt(children[i].stdout), `child-${i}`);

        const missing = new SecretStore({dataDir: path.join(dir, 'missing')});
        await assert.rejects(missing.decrypt(values[0]), /Secret key is missing/);
        assert.strictEqual(await fs.pathExists(missing.keyFile), false);
        await fs.writeFile(path.join(dir, 'secret.key'), 'broken');
        await assert.rejects(new SecretStore({dataDir: dir}).encrypt('test'), /Invalid secret key/);
        assert.strictEqual(await fs.readFile(path.join(dir, 'secret.key'), 'utf8'), 'broken');
    });
}

async function testConcurrentStoreMutations() {
    await temporary(async(dataDir) => {
        const stores = [new ReadingListStore({dataDir}), new ReadingListStore({dataDir})];
        // Include first initialization, multiple instances, and distinct mutation types.
        await Promise.all(Array.from({length: 12}, (_, i) => stores[i % 2].createList('default', `List ${i}`)));
        assert.strictEqual((await stores[0].load()).lists.length, 12);
        const list = (await stores[0].load()).lists[0];
        await Promise.all([
            stores[0].addBooks('default', list.id, ['book:1']),
            stores[1].addBooks('default', list.id, ['book:2']),
            stores[0].updateReaderProgress('default', 'book:3', {percent: 0.4}),
            stores[1].updateReaderProgress('default', 'book:4', {percent: 0.7}),
            stores[0].updateMetadataOverride('book:1', {title: 'Corrected'}),
        ]);
        const saved = await stores[0].load();
        assert.deepStrictEqual(saved.lists[0].books.map(b => b.bookUid).sort(), ['book:1', 'book:2']);
        assert.strictEqual(saved.users.find(u => u.id === 'default').readerProgress['book:3'].percent, 0.4);
        assert.strictEqual(saved.users.find(u => u.id === 'default').readerProgress['book:4'].percent, 0.7);
        const attempts = await Promise.allSettled([
            stores[0].createList('default', ''),
            stores[1].createList('default', 'After error'),
        ]);
        assert.strictEqual(attempts[0].status, 'rejected');
        assert.strictEqual(attempts[1].status, 'fulfilled');
        assert.strictEqual((await stores[0].load()).lists.length, 13);
    });
}

async function testAtomicConfigSave() {
    await temporary(async(dataDir) => {
        const ConfigManager = require('../server/config');
        const manager = new ConfigManager();
        manager.inited = true;
        manager._config = {dataDir, configFile: path.join(dataDir, 'config.json'), smtpPass: 'one'};
        const first = manager.save();
        manager._config.smtpPass = 'two';
        await Promise.all([first, manager.save()]);
        const disk = await fs.readFile(manager._config.configFile, 'utf8');
        assert.strictEqual(await new SecretStore({dataDir}).decrypt(JSON.parse(disk).smtpPass), 'two');
        const rename = fs.rename;
        const binary = process.env.INPX_RUST_CATALOG_BINARY;
        delete process.env.INPX_RUST_CATALOG_BINARY;
        fs.rename = async() => { throw new Error('simulated replacement failure'); };
        try {
            manager._config.smtpPass = 'three';
            await assert.rejects(manager.save(), /simulated replacement failure/);
        } finally {
            fs.rename = rename;
            if (binary !== undefined) process.env.INPX_RUST_CATALOG_BINARY = binary;
        }
        assert.strictEqual(await fs.readFile(manager._config.configFile, 'utf8'), disk);
        assert.ok(!(await fs.readdir(dataDir)).some(name => name.includes('.tmp-')));
        await manager.save();
        assert.strictEqual(await new SecretStore({dataDir}).decrypt((await fs.readJson(manager._config.configFile)).smtpPass), 'three');
    });
}

async function testSessionLifetimeAndMalformedCookies() {
    const security = new Security({});
    security.secret = 'test-secret';
    const middleware = security.middleware();
    const response = {setHeader: name => assert.notStrictEqual(name.toLowerCase(), 'set-cookie', 'Polling or assets must not set cookies')};
    for (let i = 0; i < 1000; i++) {
        for (const pathname of ['/health', '/ready', '/metrics', '/app.js'])
            middleware({path: pathname, headers: {}, socket: {}}, response, () => {});
    }
    assert.strictEqual(security.sessions.size, 0);
    let cookie;
    middleware({path: '/', headers: {}, socket: {}}, {setHeader: (name, value) => { if (name.toLowerCase() === 'set-cookie') cookie = value; }}, () => {});
    assert.ok(cookie.startsWith('inpx_web_session='));
    const request = {headers: {cookie}};
    const session = security.getSession(request);
    assert.ok(session);
    const realNow = Date.now;
    let now = realNow() + lifetime.idleMs + 1;
    Date.now = () => now;
    try {
        assert.strictEqual(security.getSession(request), null);
        const absolute = {headers: {}};
        security.ensureSession(absolute);
        const start = now;
        const day = 24*60*60*1000;
        while (now-start+day < lifetime.maxAgeMs) {
            now += day;
            assert.ok(security.getSession(absolute));
        }
        now = start+lifetime.maxAgeMs;
        assert.strictEqual(security.getSession(absolute), null);
    } finally {Date.now = realNow;}
    assert.deepStrictEqual(security.parseCookies('bad=%ZZ; good=value'), {good: 'value'});
    assert.strictEqual(security.unpackSessionId(`id.${'я'.repeat(64)}`), '');
    assert.strictEqual(security.hasValidCsrf({headers: {}}, 'я'.repeat(64)), false);
    assert.strictEqual(security.unpackProxyAuthCookie(security.proxyAuthCookieValue('a.b')), 'a.b');
    const oldTime = Date.now() - lifetime.maxAgeMs - 1;
    assert.strictEqual(security.unpackProxyAuthCookie(`reader.${oldTime}.${security.sign(`proxy:reader:${oldTime}`)}`), '');
    for (let i = 0; i < lifetime.maxSessions + 10; i++)
        security.ensureSession({headers: {}});
    assert.strictEqual(security.sessions.size, lifetime.maxSessions);
}

async function testNoIndexHeadersCoverStaticErrorsAndProtectedResponses() {
    await temporary(async(dir) => {
        const config = {dataDir:dir, rootPathStatic:'/library', bookPathStatic:'/book',
            publicDir:path.join(dir,'public'), bookDir:path.join(dir,'books'),
            requireAuth:true, authMode:'proxy', trustProxy:true, trustedProxyCidrs:['127.0.0.1/32'], proxyAuthHeader:'Remote-User'};
        await fs.ensureDir(config.bookDir);
        await fs.outputFile(path.join(config.publicDir,'index.html'),'<html><body>Library</body></html>');
        await fs.outputFile(path.join(config.publicDir,'bundle.0123456789abcdef.js'),'console.log("library");');
        await fs.copy(path.join(__dirname,'../client/assets/robots.txt'),path.join(config.publicDir,'robots.txt'));
        const security = new Security(config);
        await security.init();
        const app = require('express')();
        app.use(security.middleware());
        app.use(security.requiredAuthMiddleware());
        require('../server/static')(app,config,null,security);
        const server = http.createServer(app);
        await new Promise(resolve => server.listen(0,'127.0.0.1',resolve));
        const url = `http://127.0.0.1:${server.address().port}`;
        const headers = {'Remote-User':'reader'};
        const check = async(route, status, options = {}) => {
            // Raw HTTP preserves conditional headers without fetch adding Cache-Control: no-cache.
            const response = await new Promise((resolve,reject) => {
                const request = http.request(url + route,options,res => {
                    const chunks = [];
                    res.on('data',chunk => chunks.push(chunk));
                    res.on('end',() => resolve({status:res.statusCode,headers:new Headers(res.headers),body:Buffer.concat(chunks).toString()}));
                    res.on('error',reject);
                });
                request.on('error',reject); request.end();
            });
            assert.strictEqual(response.status,status,route);
            assert.strictEqual(response.headers.get('x-robots-tag'),'noindex, nofollow',route);
            return response;
        };
        try {
            await check('/library/',401);
            const document = await check('/library/',200,{headers});
            assert.strictEqual(document.headers.get('cache-control'),'no-cache, must-revalidate');
            assert.strictEqual(document.headers.get('strict-transport-security'),null);
            const script = await check('/library/bundle.0123456789abcdef.js',200,{headers});
            assert.match(script.headers.get('cache-control'),/immutable/);
            await check('/library/bundle.0123456789abcdef.js',304,{headers:{...headers,'If-None-Match':script.headers.get('etag')}});
            assert.strictEqual((await check('/library/bundle.0123456789abcdef.js',200,{method:'HEAD',headers})).body,'');
            assert.match((await check('/library/robots.txt',200,{headers})).body,/^User-agent: \*\r?\nDisallow: \/\s*$/);
            await check('/library/missing',404,{headers});
            const secure = await check('/library/',200,{headers:{...headers,'X-Forwarded-Proto':'https'}});
            assert.match(secure.headers.get('strict-transport-security'),/max-age=/);
            security.trustedProxyRanges = [];
            await check('/library/',403,{headers});
        } finally {
            await new Promise(resolve => server.close(resolve));
        }
    });
}

async function testProfileCredentialChangesRevokeSessions() {
    await temporary(async(dataDir) => {
        const Worker = require('../server/core/WebWorker');
        const worker = Object.create(Worker.prototype);
        worker.checkMyState = () => {};
        worker.readingListStore = new ReadingListStore({dataDir,adminPassword:'session-regression-fixture'});
        const user = await worker.readingListStore.createUser({name: 'Reader', login: 'reader',
            passwordHash: require('../server/core/ProfilePassword').legacy('reader', 'old')});
        await assert.rejects(worker.updateUserProfile(user.id, {login: 'renamed'}), /пароль заново/);
        const login = await worker.loginUserProfile('reader', 'old');
        await worker.updateUserProfile(user.id, {login: 'reader', name: 'Changed name'});
        assert.strictEqual(worker.getProfileSessionUser(login.profileAccessToken), user.id);
        assert.match((await worker.readingListStore.getUser(user.id)).passwordHash, /^scrypt:v1:/);
        await worker.loginUserProfile('reader', 'old');
        await worker.updateUserProfile(user.id, {passwordHash: await worker.hashProfilePassword('reader', 'new')});
        await assert.rejects(worker.requireAuthorizedUser(user.id, login.profileAccessToken), /need_profile_login/);
        await assert.rejects(worker.loginUserProfile('reader', 'old'), /Неверный/);
        const current = await worker.loginUserProfile('reader', 'new');
        await worker.updateUserProfile(user.id, {login: 'renamed'});
        assert.strictEqual(worker.getProfileSessionUser(current.profileAccessToken), '');
        const renamed = await worker.loginUserProfile('renamed', 'new');
        const realNow = Date.now, expiredAt = realNow() + lifetime.idleMs + 1;
        Date.now = () => expiredAt;
        try {assert.strictEqual(worker.getProfileSessionUser(renamed.profileAccessToken), '');}
        finally {Date.now = realNow;}
        const deleted = await worker.loginUserProfile('renamed', 'new');
        await worker.deleteUserProfile(user.id);
        assert.strictEqual(worker.getProfileSessionUser(deleted.profileAccessToken), '');
    });
}

async function testDownloaderClosesFailedTransfers() {
    const sockets = new Set();
    const server = http.createServer((req, res) => {
        if (req.url === '/ok') {
            assert.strictEqual(req.headers['x-test'], 'present');
            res.end('complete');
        } else if (req.url === '/large-header') {
            res.writeHead(200, {'content-length': '100000'});
            res.flushHeaders();
        } else if (req.url === '/large-stream') {
            res.write('too much data');
        } else if (req.url === '/stall') {
            res.write('a');
        } // /no-headers deliberately never responds.
    });
    server.on('connection', socket => {
        sockets.add(socket);
        socket.on('close', () => sockets.delete(socket));
    });
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const url = `http://127.0.0.1:${server.address().port}`;
    const downloader = new FileDownloader(8);
    const options = {timeout: 1000, idleTimeout: 100, proxy: false};
    try {
        assert.strictEqual((await downloader.load(`${url}/ok`, {...options, headers: {'x-test': 'present'}})).toString(), 'complete');
        await assert.rejects(downloader.load(`${url}/large-header`, options), /слишком большой/);
        await assert.rejects(downloader.load(`${url}/large-stream`, options), /слишком большой/);
        await assert.rejects(downloader.load(`${url}/stall`, options), /timed out/);
        await assert.rejects(downloader.load(`${url}/no-headers`, {...options, timeout: 100}), /timed out|timeout/);
        await assert.rejects(downloader.head(`${url}/no-headers`, {...options, timeout: 100}), /timeout/);
        let abort = false;
        const cancelled = downloader.load(`${url}/no-headers`, options, null, () => abort);
        abort = true;
        await assert.rejects(cancelled, /abort/);
        const deadline = Date.now() + 1000;
        while (sockets.size && Date.now() < deadline)
            await new Promise(resolve => setTimeout(resolve, 10));
        assert.strictEqual(sockets.size, 0, 'Failed downloads must close their server sockets');
    } finally {
        for (const socket of sockets)
            socket.destroy();
        await new Promise(resolve => server.close(resolve));
    }
}

async function testDownloaderVerifiesTlsCertificates() {
    const https = require('https');
    const cert = await fs.readFile(path.join(__dirname, 'fixtures/tls/localhost-cert.pem'));
    const key = await fs.readFile(path.join(__dirname, 'fixtures/tls/localhost-key.pem'));
    const server = https.createServer({key, cert}, (_req, res) => res.end('verified'));
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const url = `https://127.0.0.1:${server.address().port}`;
    const agent = new https.Agent({ca: cert});
    try {
        const downloader = new FileDownloader(100);
        await assert.rejects(downloader.load(url, {proxy: false}), /self.signed certificate/i);
        assert.strictEqual((await downloader.load(url, {proxy: false, httpsAgent: agent})).toString(), 'verified');
    } finally {
        agent.destroy();
        await new Promise(resolve => server.close(resolve));
    }
}

async function testBookRouteRejectsTraversal() {
    await temporary(async(dir) => {
        const config = {dataDir: path.join(dir, 'data'), rootPathStatic: '', bookPathStatic: '/book',
            publicDir: path.join(dir, 'data', 'public'), bookDir: path.join(dir, 'data', 'public-files', 'book')};
        await fs.ensureDir(config.bookDir);
        await fs.outputFile(path.join(config.dataDir, 'reading-lists.json'), '{}');
        const app = require('express')();
        require('../server/static')(app, config);
        const server = http.createServer(app);
        await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
        try {
            // Raw paths: fetch() would normalize the encoded dots away.
            for (const url of ['/book/%2E%2E', '/book/..%2F..', '/book/..%2F..%2Fraw', '/book/..%2F../zip']) {
                await new Promise((resolve, reject) => http.get({host: '127.0.0.1', port: server.address().port, path: url},
                    res => res.resume().on('end', resolve)).on('error', reject));
            }
            assert.ok(await fs.pathExists(path.join(config.dataDir, 'reading-lists.json')), 'Data dir must survive');
            assert.ok(await fs.pathExists(config.bookDir), 'Book cache must survive');
        } finally {
            await new Promise(resolve => server.close(resolve));
        }
    });
}

async function testAdminGetsRandomPasswordByDefault() {
    await temporary(async(dataDir) => {
        const config = {dataDir, adminLogin: 'admin', adminPassword: ''};
        const store = new ReadingListStore(config);
        const admin = (await store.load()).users.find(user => user.isAdmin);
        assert.ok(config.adminPassword.length >= 16, 'A random password must be generated');
        assert.ok(await store.verifyUserPassword(admin.id, config.adminPassword));
        assert.strictEqual(await store.verifyUserPassword(admin.id, 'admin'), false);
    });
}

async function testStoreReadErrorKeepsData() {
    await temporary(async(dataDir) => {
        const store = new ReadingListStore({dataDir, adminPassword: 'fixture'});
        await store.createList('default', 'Keep me');
        const before = await fs.readFile(store.file, 'utf8');
        const readFile = fs.readFile;
        fs.readFile = async() => { throw Object.assign(new Error('EMFILE: too many open files'), {code: 'EMFILE'}); };
        try {
            assert.equal((await store.load()).lists[0].name, 'Keep me', 'An unchanged warm snapshot does not need to read the file');
            const cold = new ReadingListStore({dataDir, adminPassword:'fixture'});
            await assert.rejects(cold.load(), /EMFILE/);
        } finally {
            fs.readFile = readFile;
        }
        assert.strictEqual(await fs.readFile(store.file, 'utf8'), before, 'A read error must not reset the store');
    });
}

async function testStoreLoadCacheStaysCurrent() {
    await temporary(async(dataDir) => {
        const [first, second] = [new ReadingListStore({dataDir, adminPassword: 'fixture'}), new ReadingListStore({dataDir, adminPassword: 'fixture'})];
        await first.load();
        const copy = await first.load();
        copy.lists.push({id: 'leaked'});
        assert.strictEqual((await first.load()).lists.length, 0, 'Mutating a loaded copy must not reach the cache');
        await second.createList('default', 'From another instance');
        assert.deepStrictEqual((await first.load()).lists.map(list => list.name), ['From another instance']);
    });
}

// Author bios and FB2 annotations come from library files and are shown with v-html.
async function testLibraryHtmlIsCleaned() {
    const {safeHtml} = require('../shared/safeHtml');
    assert.strictEqual(safeHtml('<P align="justify">Bio <b>bold</b><br/>&nbsp;&#171;q&#187;</P>'),
        '<p>Bio <b>bold</b><br>&nbsp;&#171;q&#187;</p>');
    assert.strictEqual(safeHtml('<subtitle>Part 1</subtitle>'), 'Part 1', 'Unknown tags are dropped, text stays');
    assert.strictEqual(safeHtml('&lt;b&gt; and a < b'), '&lt;b&gt; and a &lt; b', 'Escaped text stays text');
    for (const hostile of ['<img src=x onerror=alert(1)>', '<svg/onload=alert(1)>', '<p onclick="alert(1)">x</p>',
        '<a href="javascript:alert(1)">x</a>', '<b\nonmouseover=alert(1)>x</b>', '<scr<script>ipt>alert(1)</script>',
        '<p title="a>b" onmouseover="alert(1)">x</p>', '<iframe srcdoc="<script>alert(1)</script>">'])
        assert.ok(!/<(?!\/?(p|br|b|i|u|em|strong|h[1-6]|sub|sup|ul|ol|li|blockquote|div|span)>)/i.test(safeHtml(hostile)), hostile);
}

async function testProfileGenreFilterAndAdminOnlyPresets() {
    const profileGenreFilter = require('../shared/ProfileGenreFilter');
    const childPreset = profileGenreFilter.BUILTIN_PRESETS.find(item => item.id === 'builtin-children');
    assert.ok(childPreset && childPreset.mode === 'allow' && childPreset.child === true);
    assert.strictEqual(profileGenreFilter.badge(childPreset).label, 'Детский');
    assert.strictEqual(profileGenreFilter.allowsBook(childPreset, {genre: 'child_tale'}), true);
    assert.strictEqual(profileGenreFilter.allowsBook(childPreset, {genre: 'sf'}), false);

    const excludeFilter = profileGenreFilter.normalizeFilter({mode: 'exclude', genres: ['love_erotica'], child: false}, {strict: true});
    assert.strictEqual(profileGenreFilter.badge(excludeFilter).label, 'Ограничен');
    assert.strictEqual(profileGenreFilter.allowsBook(excludeFilter, {genre: 'sf'}), true);
    assert.strictEqual(profileGenreFilter.allowsBook(excludeFilter, {genre: 'sf,love_erotica'}), false);
    const filteredTree = profileGenreFilter.filterGenreTree(excludeFilter, [
        {name: 'Фантастика', value: [{name: 'НФ', value: 'sf'}]},
        {name: 'Любовные', value: [{name: 'Эротика', value: 'love_erotica'}]},
    ]);
    assert.strictEqual(filteredTree.length, 1);
    assert.strictEqual(filteredTree[0].value[0].value, 'sf');

    await temporary(async(dataDir) => {
        const store = new ReadingListStore({dataDir, adminLogin: 'admin', adminPassword: 'fixture-admin-password'});
        const kid = await store.createUser({
            name: 'Ребёнок',
            login: 'kid',
            genreFilter: {mode: 'allow', genres: ['child_tale'], child: true},
        });
        assert.deepStrictEqual(kid.genreFilter, {mode: 'allow', genres: ['child_tale'], child: true});

        await assert.rejects(
            () => store.setUserGenreFilter('admin', 'admin', {mode: 'exclude', genres: ['love_erotica'], child: false}),
            /администратора/i,
        );
        await assert.rejects(
            () => store.setUserGenreFilter(kid.id, kid.id, {mode: 'none', genres: [], child: false}),
            /администратор/i,
        );
        await assert.rejects(
            () => store.updateUser(kid.id, {name: 'Ребёнок', genreFilter: {mode: 'none', genres: [], child: false}}, {isAdminActor: false}),
            /администратор/i,
        );
        const renamed = await store.updateUser(kid.id, {name: 'Петя'}, {isAdminActor: false});
        assert.deepStrictEqual(renamed.genreFilter, {mode: 'allow', genres: ['child_tale'], child: true});

        const updated = await store.setUserGenreFilter('admin', kid.id, {mode: 'exclude', genres: ['love_erotica'], child: false});
        assert.deepStrictEqual(updated.genreFilter, {mode: 'exclude', genres: ['love_erotica'], child: false});

        const saved = await store.saveGenreFilterPreset('admin', {name: 'Подростковый', mode: 'exclude', genres: ['love_erotica', 'home_sex'], child: false});
        assert.strictEqual(saved.genreFilterPresets.length, 1);
        await assert.rejects(
            () => store.saveGenreFilterPreset('admin', {name: 'подростковый', mode: 'exclude', genres: ['love_erotica'], child: false}),
            /уже существует/i,
        );
        await assert.rejects(
            () => store.saveGenreFilterPreset(kid.id, {name: 'Попытка', mode: 'exclude', genres: ['sf'], child: false}),
            /администратор/i,
        );

        const reloaded = new ReadingListStore({dataDir, adminLogin: 'admin', adminPassword: 'fixture-admin-password'});
        const presets = await reloaded.getGenreFilterPresets();
        assert.strictEqual(presets.length, 1);
        assert.strictEqual(presets[0].name, 'Подростковый');

        const deleted = await reloaded.deleteGenreFilterPreset('admin', saved.preset.id);
        assert.strictEqual(deleted.genreFilterPresets.length, 0);
    });
}

async function testGenrePolicyForNodeContent() {
    await temporary(async(dataDir) => {
        const config = {
            dataDir, adminPassword: 'fixture-admin-password', rootPathStatic: '', bookPathStatic: '/book',
            publicDir: path.join(dataDir, 'public'), bookDir: path.join(dataDir, 'books'), opds: {enabled: true},
        };
        const store = new ReadingListStore(config);
        const reader = await store.createUser({
            name: 'Читатель', login: 'reader',
            passwordHash: require('../server/core/ProfilePassword').legacy('reader', 'fixture-reader-password'),
            opdsEnabled: true, opdsAuthEnabled: true,
        });
        await store.setUserGenreFilter('admin', 'default', {mode: 'exclude', genres: ['sf']});
        const worker = Object.assign(Object.create(require('../server/core/WebWorker').prototype), {
            readingListStore: store,
            getProfileSessionUser: async() => '',
            getBookRecordByUid: async uid => uid === 'sample' ? {_uid: uid, genre: 'sf'} : null,
            getBookLink: async function(uid, restriction) {
                await this.assertBookAllowedForFilter(uid, restriction);
                return {link:'/book/fixture', downFileName:'fixture.fb2'};
            },
            checkMyState: () => {},
            getBookLibraryRating: async() => ({count:1}),
        });
        const restriction = await worker.resolveGenreFilter(reader.id);
        assert.deepEqual(restriction.genres, ['sf']);
        const exchange = require('../server/core/LibraryExchange');
        await assert.rejects(() => exchange.respond(worker, {kind:'rating', bookUid:'sample'}, restriction),
            /Книга недоступна/);
        await assert.rejects(() => exchange.respond(worker, {kind:'ratings'}, restriction), /Экспорт полного каталога/);
        assert.deepEqual(await exchange.respond(worker, {kind:'rating', bookUid:'sample'}), {rating:{count:1}});

        await fs.outputFile(path.join(config.bookDir, 'fixture.raw'), 'cache fixture');
        const security = new Security(config);
        await security.init();
        const app = require('express')();
        app.use(security.middleware());
        require('../server/static')(app, config, worker, security);
        const server = http.createServer(app);
        await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
        const status = async(route, headers) => {
            const response = await fetch(`http://127.0.0.1:${server.address().port}${route}`, {headers, redirect:'manual'});
            await response.arrayBuffer();
            return response.status;
        };
        try {
            const book = '/book/by-uid?uid=sample';
            const cover = '/cover/by-uid?uid=sample';
            assert.equal(await status(book), 403);
            assert.equal(await status(cover), 403);
            assert.equal(await status('/book/fixture.raw'), 403);
            assert.equal(await status('/cover/3'), 403);
            assert.equal(await status(`${book}&user=${reader.id}`), 401);
            assert.equal(await status(`${cover}&user=${reader.id}`), 401);
            const headers = {authorization:'Basic ' + Buffer.from('reader:fixture-reader-password').toString('base64')};
            assert.equal(await status(`${book}&user=${reader.id}`, headers), 302);
        } finally {
            await new Promise(resolve => server.close(resolve));
        }
    });
}

module.exports = [testNoIndexHeadersCoverStaticErrorsAndProtectedResponses, testBookRouteRejectsTraversal, testLibraryHtmlIsCleaned,
    testProfileGenreFilterAndAdminOnlyPresets, testGenrePolicyForNodeContent,
    testStoreLoadCacheStaysCurrent, testStoreReadErrorKeepsData, testAdminGetsRandomPasswordByDefault,
    testConcurrentSecretKeyCreation, testConcurrentStoreMutations, testAtomicConfigSave,
    testSessionLifetimeAndMalformedCookies, testProfileCredentialChangesRevokeSessions,
    testDownloaderClosesFailedTransfers, testDownloaderVerifiesTlsCertificates, testWebSocketOriginUsesTrustedProxyPairs,
    testWebSocketConnectionReportsFailuresWithoutNativeMessage,
    testWebSocketRecoversFromSilentConnectionWithoutCancellingOtherRequests,
    testWebSocketConnectionOpenDoesNotPoisonOnThrowOrAbort,
    testLoginRateReservesAttemptsDuringCredentialVerification, testLibraryAccessChallengesExpireAndPromoteOnlyOnUse];
