const assert = require('assert');
const fs = require('fs-extra');
const path = require('path');
const os = require('os');
const {execFile} = require('node:child_process');
const {promisify} = require('node:util');
const naming = require('../server/core/BookNaming');
const ZipReader = require('../server/core/ZipReader');

async function fixture(fn) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-book-naming-'));
    try { await fn(dir); } finally { await fs.remove(dir); }
}

async function testBookNamingConditionalTemplatesAndSafeFilenames() {
    const book = {title:'Доктор Гарин', author:'Сорокин Владимир', series:'Доктор Гарин', serno:2, ext:'fb2'};
    const config = {bookFilenameTemplate:'[${NUMBER_PADDED} - ]${TITLE}', bookTitleTemplate:'[${NUMBER_PADDED} - ]${TITLE}'};
    const names = ['INPX_BOOK_FILENAME_TEMPLATE', 'INPX_BOOK_TITLE_TEMPLATE'];
    const [filenameEnv, titleEnv] = names;
    const previous = names.map(name => process.env[name]);
    const basePath = require.resolve('../server/config/base');
    try {
        delete process.env[titleEnv];
        assert.strictEqual(naming.filename(book, 'old.fb2', 'fb2', config), '02 - Доктор Гарин.fb2');
        assert.strictEqual(naming.title(book, 'epub', config), '02 - Доктор Гарин');
        assert.strictEqual(naming.title({...book, serno:0}, 'epub', config), 'Доктор Гарин');
        assert.strictEqual(naming.title({...book, serno:2.5}, 'epub', config), '02.5 - Доктор Гарин');
        assert.strictEqual(naming.render('${AUTHOR} / ${SERIES} / ${NUMBER} / ${EXT}', book, 'kepub.epub'), 'Сорокин Владимир / Доктор Гарин / 2 / kepub.epub');
        assert.strictEqual(naming.filename(book, 'old.fb2', 'fb2', {}), 'old.fb2');
        assert.strictEqual(naming.title(book, 'epub', {}), null);
        assert.strictEqual(naming.filename(book, 'old.epub', 'epub', {bookFilenameTemplate:'${TITLE}.${EXT}'}), 'Доктор Гарин.epub');
        assert.strictEqual(naming.filename({title:'../CON'}, 'old.fb2', 'fb2', {bookFilenameTemplate:'${TITLE}'}), '_CON.fb2');
        assert.strictEqual(naming.filename({title:'..'}, 'old.fb2', 'fb2', {bookFilenameTemplate:'${TITLE}'}), 'old.fb2');
        assert.ok(Buffer.byteLength(naming.filename({title:'Я'.repeat(300)}, 'old.epub', 'epub', {bookFilenameTemplate:'${TITLE}'})) <= 205);
        assert.strictEqual(naming.render('[${NUMBER} ]${TITLE}', {...book, title:'${AUTHOR} {{ test }}'}), '2 ${AUTHOR} {{ test }}');
        assert.throws(() => naming.render('[${UNKNOWN}]${TITLE}', {...book, serno:0}), /Неизвестное поле/);

        process.env[filenameEnv] = config.bookFilenameTemplate;
        process.env[titleEnv] = config.bookTitleTemplate;
        delete require.cache[basePath];
        const base = require(basePath);
        assert.strictEqual(base.bookFilenameTemplate, config.bookFilenameTemplate);
        const saved = {bookTitleTemplate:'${SERIES}: ${TITLE}'};
        assert.strictEqual(naming.title(book, 'epub', saved), '02 - Доктор Гарин');
        process.env[titleEnv] = '';
        assert.strictEqual(naming.title(book, 'epub', saved), null);
    } finally {
        names.forEach((name, index) => { if (previous[index] === undefined) delete process.env[name]; else process.env[name] = previous[index]; });
        delete require.cache[basePath]; require(basePath);
    }
}

async function testBookTitleTemplateSeparatesLaunchOverrideFromSavedConfig() {
    await fixture(async dir => {
        const run = promisify(execFile);
        await run(process.execPath, ['-e', `
            const assert = require('node:assert/strict');
            const fs = require('node:fs/promises');
            const path = require('node:path');
            const ConfigManager = require(process.argv[1]);
            const {title} = require(process.argv[2]);
            const dir = process.argv[3];
            const savedTemplate = process.argv[4];
            const file = path.join(dir, 'config.json');
            const book = {title:'Title'};
            const read = async () => JSON.parse(await fs.readFile(file, 'utf8'));
            (async () => {
                const manager = new ConfigManager();
                await manager.init(dir, file);
                await manager.load();
                assert.equal(title(book, 'epub', manager.config), 'Launch Title');
                assert.equal((await read()).bookTitleTemplate, '');
                manager.config = {bookTitleTemplate:savedTemplate};
                await manager.save();
                await manager.load();
                assert.equal((await read()).bookTitleTemplate, savedTemplate);
                assert.equal(title(book, 'epub', manager.config), 'Launch Title');
                delete process.env.INPX_BOOK_TITLE_TEMPLATE;
                assert.equal(title(book, 'epub', manager.config), 'Saved Title');
            })().catch(error => { console.error(error); process.exitCode = 1; });
        `, require.resolve('../server/config'), require.resolve('../server/core/BookNaming'), dir, 'Saved ${TITLE}'], {
            env:{...process.env, INPX_BOOK_TITLE_TEMPLATE:'Launch ${TITLE}'},
        });
    });
}

async function testBookTitleOverrideKeepsConfigAndSeparatesConversionCache() {
    await fixture(async dir => {
        const Module = require('module'), yaml = require('js-yaml');
        const filename = require.resolve('../server/core/BookConverter');
        const nativeRequire = Module.createRequire(filename);
        const isolated = new Module(filename, module); isolated.filename = filename; isolated.paths = module.paths;
        const css = path.join(dir, 'style.css'), configPath = path.join(dir, 'config.yaml');
        await fs.writeFile(css, 'body {color:black;}');
        const originalConfig = 'document:\n  stylesheet_path: style.css\n  metainformation:\n    creator_name_template: "{{ .FirstName }}"\n';
        await fs.writeFile(configPath, originalConfig);
        let effectiveFile;
        isolated.require = name => name === './ConversionRuntime' ? {
            ConversionRuntime: require('../server/core/ConversionRuntime').ConversionRuntime,
            runProcess: async(command, args, processOptions) => {
                assert.strictEqual(processOptions.cwd, dir, 'Keep relative CSS/font paths based at original config directory');
                if (args.includes('dumpconfig')) {
                    if (args.length === 4) await fs.writeFile(args[3], yaml.dump({document:{stylesheet_path:'style.css', metainformation:{creator_name_template:'{{ .FirstName }}'}}}));
                    return;
                }
                effectiveFile = args[1];
                const data = yaml.load(await fs.readFile(effectiveFile, 'utf8'));
                assert.strictEqual(data.document.stylesheet_path, 'style.css');
                assert.strictEqual(data.document.metainformation.creator_name_template, '{{ .FirstName }}');
                assert.strictEqual(data.document.metainformation.title_template, '{{ "02 - Название {{literal}}" }}');
                await fs.outputFile(path.join(args.at(-1), 'result.epub'), 'converted');
            },
        } : nativeRequire(name);
        isolated._compile(await fs.readFile(filename, 'utf8'), filename);
        const inputFile = path.join(dir, 'source.fb2'); await fs.writeFile(inputFile, 'original');
        const options = {inputFile, cacheBasePath:path.join(dir,'cache'), sourceFileName:'source.fb2', downFileName:'old.fb2', format:'epub',
            book:{title:'Название {{literal}}',serno:2}, config:{conversionEnabled:true, fb2cngConfigPath:configPath,
                bookTitleTemplate:'[${NUMBER_PADDED} - ]${TITLE}', bookFilenameTemplate:'${TITLE}'}};
        const plain = await isolated.exports.getConversionCacheInfo({...options, config:{...options.config, bookTitleTemplate:''}});
        const changed = await isolated.exports.getConversionCacheInfo(options);
        assert.notStrictEqual(changed.filePath, plain.filePath);
        assert.notStrictEqual(changed.filePath, (await isolated.exports.getConversionCacheInfo({...options, book:{...options.book,serno:3}})).filePath);
        const named = await isolated.exports.getConversionCacheInfo({...options, config:{...options.config, bookFilenameTemplate:'${AUTHOR}'}});
        assert.strictEqual(named.filePath, changed.filePath, 'Download naming must not regenerate identical book bytes');
        const prepared = await isolated.exports.prepareConvertedFile(options);
        assert.strictEqual(prepared.downloadName, 'Название {{literal}}.epub');
        assert.strictEqual(await fs.pathExists(effectiveFile), false);
        assert.strictEqual(await fs.readFile(configPath, 'utf8'), originalConfig);
        assert.strictEqual(await fs.readFile(inputFile, 'utf8'), 'original');
    });
}

async function startBookDownloadServer(dir, security = null) {
    const bookDir = path.join(dir,'book'); await fs.ensureDir(bookDir);
    const hash = 'abcdef1234567890';
    const records = [{id:1,_uid:'one',author:'Автор Один',title:'Название',series:'Серия',serno:2,ext:'fb2',file:'1',folder:''},
        {id:2,_uid:'two',author:'Автор Два',title:'Вторая',serno:3,ext:'fb2',file:'2',folder:''}];
    const source = Buffer.from('<FictionBook><body><section><p>Original source</p></section></body></FictionBook>');
    const utils = require('../server/core/utils');
    await fs.writeFile(path.join(bookDir,hash), await utils.gzipBuffer(source));
    await fs.writeJson(path.join(bookDir,hash+'.d.json'), {assetVersion:'fb2-images-v7',downFileName:'old.fb2',size:source.length});
    const worker = Object.create(require('../server/core/WebWorker').prototype);
    const config = {bookDir,bookPathStatic:'/book',rootPathStatic:'',publicFilesDir:dir,publicDir:dir,libDir:dir,
        bookFilenameTemplate:'[${NUMBER_PADDED} - ]${TITLE}'};
    worker.config = config; worker.checkMyState = () => {};
    worker.db = {esc:JSON.stringify, select:async({table,where}) => {
        const uid = where.includes('"two"') ? 'two' : 'one';
        return table === 'file_hash' ? [{id:uid,hash}] : [records.find(row => row._uid === uid)];
    }};
    const app = require('express')(); require('../server/static')(app, config, worker, security);
    const server = require('http').createServer(app);
    await new Promise(resolve => server.listen(0,'127.0.0.1',resolve));
    const base = `http://127.0.0.1:${server.address().port}`;
    return {base, server, worker, config, records, source, bookDir, hash};
}

async function testOpdsDirectDownloadsPreserveAccessAndBookNames() {
    await fixture(async dir => {
        const security = {
            getSession: req => req.get('cookie') === 'sid=reader' ? {profileAccessToken:'fixture-token'} : null,
            withLoginAttempt: (req, scope, verify) => verify(),
        };
        const {base, server, worker, config, records, source, hash} = await startBookDownloadServer(dir, security);
        try {
            const user = {id:'reader', login:'reader', genreFilter:{mode:'allow',genres:['child_sf']}};
            records[0].genre = 'child_sf';
            config.allowAnonymousAccess = false;
            config.opds = {enabled:true};
            worker.getProfileSessionUser = token => token === 'fixture-token' ? user.id : '';
            worker.readingListStore = {
                load: async() => ({users:[user]}),
                findOpdsIdentity: async(login, password) => login === user.login && password === 'fixture' ? user : null,
            };
            const downloads = [];
            worker.serverActivity = {record: (...args) => downloads.push(args)};
            const headers = {authorization:'Basic ' + Buffer.from('reader:fixture').toString('base64')};
            const request = (path, options = {}) => fetch(base + path, {redirect:'manual', headers, ...options});
            const raw = '/book/by-uid/book.fb2?uid=one&format=raw&filename=ascii';
            assert.equal((await request(raw, {headers:{}})).status, 401);
            assert.equal((await request(raw + '&user=other')).status, 403);
            assert.equal((await request('/book/by-uid?uid=two&format=raw')).status, 403);
            assert.equal((await request('/book/by-uid?uid=one')).status, 302, 'Keep the implicit-format browser redirect');
            assert.equal((await request(raw, {method:'HEAD'})).status, 200);
            const part = await request(raw, {headers:{...headers, range:'bytes=0-7'}});
            assert.equal(part.status, 206);
            assert.equal(part.headers.get('content-range'), `bytes 0-7/${source.length}`);
            assert.ok(Buffer.from(await part.arrayBuffer()).equals(source.subarray(0,8)));
            assert.deepStrictEqual(downloads, [], 'Neither HEAD nor partial ranges count as complete downloads');

            const response = await request(raw);
            assert.equal(response.status, 200);
            assert.equal(response.headers.get('location'), null);
            assert.match(response.headers.get('cache-control'), /private.*no-store/);
            assert.equal(response.headers.get('content-disposition'), 'attachment; filename="02 - Nazvanie.fb2"');
            assert.ok(Buffer.from(await response.arrayBuffer()).equals(source));
            assert.equal((await request(`/book/${hash}/raw?uid=one`, {headers:{}})).status, 401);

            const archive = await request('/book/by-uid?uid=one&zip=1&user=reader', {headers:{cookie:'sid=reader'}});
            assert.equal(archive.status, 200, 'A verified profile scope also supports direct ZIP downloads');
            assert.equal(archive.headers.get('content-type'), 'application/zip');
            assert.ok(archive.headers.get('content-disposition').includes(encodeURIComponent('02 - Название.fb2.zip')));
            const file = path.join(dir,'opds.zip'); await fs.writeFile(file, Buffer.from(await archive.arrayBuffer()));
            const zip = new ZipReader(); await zip.open(file);
            try { assert.deepStrictEqual(Object.keys(zip.entries), ['02 - Название.fb2']); } finally {await zip.close();}
            assert.deepStrictEqual(downloads, [['reader','downloads',1], ['reader','downloads',1]]);
        } finally {server.closeAllConnections(); await new Promise(resolve => server.close(resolve));}
    });
}

async function testBookNamingAppliesToLegacyCacheAndSharedHttpDownloads() {
    await fixture(async dir => {
        const {base, server, worker, config, records, source, bookDir, hash} = await startBookDownloadServer(dir);
        try {
            for (const [uid,name] of [['one','02 - Название.fb2'],['two','03 - Вторая.fb2']]) {
                const response = await fetch(`${base}/book/by-uid?uid=${uid}&format=raw`);
                assert.strictEqual(response.status,200);
                assert.ok(response.headers.get('content-disposition').includes(encodeURIComponent(name)));
                assert.match(response.headers.get('content-disposition'), /^attachment; filename="[A-Za-z0-9._ -]+\.fb2"; filename\*=UTF-8''/);
                assert.ok(new URL(response.url).pathname.endsWith('.fb2'), 'Legacy devices can read the extension from the final URL');
                assert.equal(decodeURIComponent(new URL(response.url).pathname.split('/').at(-1)), uid === 'one' ? '02 - Nazvanie.fb2' : '03 - Vtoraya.fb2',
                    'A device using the URL instead of filename* gets a readable book name');
                assert.ok(Buffer.from(await response.arrayBuffer()).equals(source));
            }
            for (const [title,ascii] of [
                ['Калгари 88. Том 10','Kalgari 88_ Tom 10'],
                ['Grüße aus Köln — Straße','Grusse aus Koln Strasse'],
                ['Viņi bez maskās. 1966','Vini bez maskas_ 1966'],
            ]) {
                records[0].title=title;
                const response=await fetch(`${base}/book/by-uid/book.fb2?uid=one&format=raw&filename=ascii`);
                assert.equal(response.status,200);
                assert.equal(response.headers.get('content-disposition'),`attachment; filename="02 - ${ascii}.fb2"`);
                assert.equal(new URL(response.url).searchParams.get('filename'),'ascii','The redirect preserves the e-reader naming mode');
                assert.equal(decodeURIComponent(new URL(response.url).pathname.split('/').at(-1)),`02 - ${ascii}.fb2`);
                assert.ok(Buffer.from(await response.arrayBuffer()).equals(source),'Renaming must not change the book contents');
                const modern=await fetch(`${base}/book/by-uid?uid=one&format=raw`);
                assert(modern.headers.get('content-disposition').includes(`filename*=UTF-8''${encodeURIComponent('02 - '+title+'.fb2')}`));
                await modern.body.cancel();
            }
            records[0].title='Название';
            let archiveIndex = 0;
            const assertZipName = async expected => {
                const response = await fetch(`${base}/book/by-uid?uid=one&zip=1`);
                const file = path.join(dir,`zip-${archiveIndex++}.zip`); await fs.writeFile(file,Buffer.from(await response.arrayBuffer()));
                const zip = new ZipReader(); await zip.open(file);
                try { assert.deepStrictEqual(Object.keys(zip.entries),[expected]); } finally {await zip.close();}
            };
            await assertZipName('02 - Название.fb2');
            config.bookFilenameTemplate = '${TITLE}';
            await assertZipName('Название.fb2');
            const legacy = await fetch(`${base}/book/${hash}/raw`);
            assert.ok(legacy.headers.get('content-disposition').includes(encodeURIComponent('Название.fb2')));
            await fs.remove(path.join(bookDir,hash+'.d.json'));
            worker.restoreBook = async(uid,folder,file,defaultName) => {
                assert.strictEqual(defaultName, 'Автор О._Название.fb2', 'Cache descriptor must retain default name when launch template is removed');
                await fs.writeJson(path.join(bookDir,hash+'.d.json'), {bookUid:uid,assetVersion:'fb2-images-v7',downFileName:defaultName,size:source.length});
                return `/book/${hash}`;
            };
            assert.strictEqual((await fetch(`${base}/book/by-uid?uid=one&format=raw`)).status,200);
            config.bookFilenameTemplate = '';
            const defaultDownload = await fetch(`${base}/book/by-uid?uid=one&format=raw`);
            assert.ok(defaultDownload.headers.get('content-disposition').includes(encodeURIComponent('Автор О._Название.fb2')));
            const alias = await fetch(`${base}/book/by-uid/book.mobi?uid=one&format=raw`);
            assert.equal(alias.status,200);assert.ok(new URL(alias.url).pathname.endsWith('.fb2'),'The cosmetic filename cannot change the actual format');
            config.bookFilenameTemplate = '${UNKNOWN}';
            assert.strictEqual((await fetch(`${base}/book/by-uid?uid=one&format=raw`)).status,500);
        } finally {server.closeAllConnections(); await new Promise(resolve => server.close(resolve));}
    });
}

async function testBookNamingBatchZipKeepsDistinctNames() {
    await fixture(async dir => {
        const source = path.join(dir,'source.fb2'); await fs.writeFile(source,'source');
        const records = [{_uid:'one',title:'Название',series:'Серия',serno:2,ext:'fb2'},
            {_uid:'two',title:'Название',series:'Серия',serno:2,ext:'fb2'}, {_uid:'three',title:'Без серии',ext:'fb2'}];
        const worker = {config:{tempDir:dir,bookPathStatic:'/book',bookFilenameTemplate:'[${NUMBER_PADDED} - ]${TITLE}'},checkMyState:()=>{},
            getPreparedBookFile:async uid => ({rawFile:source,book:records.find(book => book._uid === uid)})};
        const batch = require('../server/core/BatchDownload');
        const result = await batch.create(worker,'test',{bookUids:records.map(book => book._uid)});
        const file = path.join(dir,`batch-${path.basename(result.url)}.zip`);
        const zip = new ZipReader(); await zip.open(file);
        try { assert.deepStrictEqual(Object.keys(zip.entries),['Серия/02 - Название.fb2','Серия/02 - Название_2.fb2','Вне серий/Без серии.fb2']); }
        finally {await zip.close();}
    });
}

async function testBookDownloadHeadersKeepOneExtensionForLegacyAndUnicodeForModernBrowsers() {
    const {fallbackFilename, disposition} = require('../server/core/BookDownloadHeaders');
    assert.equal(fallbackFilename('A. Writer.Book.mobi'), 'A_ Writer_Book.mobi');
    assert.equal(fallbackFilename('А. Автор.Книга.mobi'), 'A_ Avtor_Kniga.mobi');
    assert.equal(fallbackFilename('Anetta78_Туман.mobi'), 'Anetta78_Tuman.mobi');
    assert.equal(fallbackFilename('Ёжик, Щука и Фьорд.epub'), 'Yozhik Shchuka i Ford.epub');
    assert.equal(fallbackFilename('François – Café.pdf'), 'Francois Cafe.pdf');
    assert.equal(fallbackFilename('Grüße – Straße – ÜBER.mobi'), 'Grusse Strasse UBER.mobi');
    assert.equal(fallbackFilename('Книга. Том 1.kepub.epub'), 'Kniga_ Tom 1.kepub.epub');
    assert.equal(fallbackFilename('..\\folder/../../Книга.mobi'), 'Kniga.mobi');
    assert.equal(fallbackFilename('CON.mobi'), 'book-CON.mobi');
    assert.match(fallbackFilename('漢字.mobi'), /^book-[a-f0-9]{12}\.mobi$/);
    const long = 'Название '.repeat(100);
    const first = fallbackFilename(long + 'Первый.mobi'), second = fallbackFilename(long + 'Второй.mobi');
    assert(first.length <= 185); assert.match(first, /^Nazvanie.*-[a-f0-9]{12}\.mobi$/); assert.notEqual(first, second);
    assert.notEqual(fallbackFilename('Первая.mobi'), fallbackFilename('Вторая.mobi'));
    const header = disposition('А. Автор.Книга.mobi');
    assert.match(header, /^attachment; filename="[^".]+\.mobi"; filename\*=UTF-8''/);
    assert(header.endsWith(encodeURIComponent('А. Автор.Книга.mobi')));
    assert(!disposition('bad"\r\nname.mobi').includes('\r\n'));
    assert.equal(disposition('Калгари 88. Том 10.mobi',{asciiOnly:true}),'attachment; filename="Kalgari 88_ Tom 10.mobi"');
    assert.equal(disposition('Grüße – Straße.mobi',{asciiOnly:true}),'attachment; filename="Grusse Strasse.mobi"');
    assert.equal(disposition('Книга.kepub.epub',{asciiOnly:true}),'attachment; filename="Kniga.kepub.epub"');
    assert.match(disposition('漢字.mobi',{asciiOnly:true}),/^attachment; filename="book-[a-f0-9]{12}\.mobi"$/);
    assert(!disposition('bad"\r\nname.mobi',{asciiOnly:true}).includes('\r\n'));
}

module.exports = [testBookDownloadHeadersKeepOneExtensionForLegacyAndUnicodeForModernBrowsers,testBookNamingConditionalTemplatesAndSafeFilenames,
    testBookTitleTemplateSeparatesLaunchOverrideFromSavedConfig, testBookTitleOverrideKeepsConfigAndSeparatesConversionCache,
    testBookNamingAppliesToLegacyCacheAndSharedHttpDownloads, testOpdsDirectDownloadsPreserveAccessAndBookNames,
    testBookNamingBatchZipKeepsDistinctNames];
