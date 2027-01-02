const assert = require('assert');
const fs = require('fs-extra');
const os = require('os');
const path = require('path');
const {distance, relevance, scope} = require('../shared/CatalogDiscovery');
const {normalizeLanguageFilter, languageOptions, sortIndexRows} = require('../client/components/Library/catalogLanguages');

function testCatalogLanguages() {
    const options = languageOptions(['ar','en','am','ru','ja','en'],true);
    assert.deepEqual(options.map(option=>option.value),['ru','en','','am','ar','ja']);
    assert.deepEqual(languageOptions(['am','ar']).map(option=>option.value),['am','ar']);
    assert.deepEqual(languageOptions([' RU ', 'ru', '', 'EN']).map(option => option.value), ['ru', 'en']);
    assert.equal(normalizeLanguageFilter(' RU, en ,ru,, '), 'ru,en');
    const prefixes = ['9','Я','Ж','Ё','Е','B','A','@','م','ج','カ','あ','山','Ї'];
    const groups = prefixes.map(prefix=>({prefix}));
    const ordered = lang=>sortIndexRows(groups,'prefix','',lang).map(group=>group.prefix);
    assert.deepEqual(ordered('ru').slice(0,4),['Е','Ё','Ж','Я']);
    assert.deepEqual(ordered('en').slice(0,2),['A','B']);
    assert.deepEqual(ordered('ar').slice(0,2),['ج','م']);
    assert.deepEqual(new Set(ordered('ja').slice(0,3)),new Set(['カ','あ','山']));
    assert.deepEqual(ordered('ru').slice(-2),['9','@']);
    assert.deepEqual(ordered('').slice(0,6),['Е','Ё','Ж','Я','A','B']);
    assert.deepEqual(sortIndexRows([{name:'Том B'},{name:'Том Ж'}],'name','том','ru').map(row=>row.name),['Том Ж','Том B']);
    assert.deepEqual(groups.map(group=>group.prefix),prefixes);
}

async function fixture(work, books) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-discovery-'));
    const db = new (require('jembadb').JembaDb)();
    let searcher;
    try {
        const library = path.join(dir, 'books'); await fs.ensureDir(library);
        const entries = books || [
            ['Косточка', 'Толстой', 'Рассказы', 'ru'], ['Ася', 'Тургенев', 'Рассказы', 'ru'],
            ['Детство', 'Толстой', 'Трилогия', 'ru'], ['Childhood', 'Толстой', 'Trilogy', 'en'],
        ];
        for (let i = 0; i < entries.length; i++) {
            const [title, author, series, lang] = entries[i];
            await fs.writeFile(path.join(library, `${i}.fb2`), `<FictionBook><description><title-info><author><last-name>${author}</last-name></author><book-title>${title}</book-title><sequence name="${series}" number="${i + 1}"/><lang>${lang}</lang></title-info></description><body><section><p>Text</p></section></body></FictionBook>`);
        }
        const config = {dataDir: path.join(dir, 'data'), libDir: library, inpxFilterFile: path.join(dir, 'no-filter'),
            dbVersion: 14, queryCacheEnabled: true, queryCacheMemSize: 30, queryCacheDiskSize: 0,
            librarySources: [{id: 'own', name: 'Own', type: 'folder', libDir: library}]};
        await fs.ensureDir(config.dataDir); await db.lock({dbPath: path.join(config.dataDir, 'db'), create: true});
        await new (require('../server/core/DbCreator'))(config).run(db, () => {}); await db.openAll();
        searcher = new (require('../server/core/DbSearcher'))(config, db); await searcher.init();
        const worker = {db, dbSearcher: searcher, libraryAssetGeneration: 1, applyMetadataOverridesToSearchResult: async() => {},
            readingListStore: {getMetadataOverrides: async() => ({})}};
        const service = new (require('../server/core/CatalogDiscovery'))(worker);
        await work(service, worker);
        await service.close();
    } finally {if (searcher) await searcher.close(); await db.unlock().catch(() => {}); await fs.remove(dir);}
}

async function testCatalogDiscoveryIndexedSuggestionsAndScopedAlphabet() {
    assert.strictEqual(distance('толстой', 'толстйо', 1), 1);
    assert.strictEqual(distance('толстой', 'тургенев', 1), 2);
    assert(relevance('Ася', 'ася') > relevance('Ася и другие рассказы', 'ася'));
    assert.throws(() => scope({lang: '~.*'}));
    await fixture(async(service, worker) => {
        const author = await service.suggest({query: 'тол'});
        assert.strictEqual(author.groups.find(group => group.kind === 'author').items[0].name, 'Толстой');
        const selectedAuthor = (await worker.dbSearcher.search('author', {author:'тол', lang:'ru'})).found[0];
        const expanded = await worker.dbSearcher.getAuthorBookList(selectedAuthor.id);
        const list = require('./catalog-list-filter-tests').createWebList();
        for (const [lang, expected] of [['ru', 2], ['en', 1], ['ru', 2]]) {
            list.search = {lang};
            assert.strictEqual(list.filterBooks(expanded.books).length, expected, 'Expanded author lists apply the current language even to cached books');
            const page = await service.entity({kind:'author', name:'Толстой', filters:{lang}});
            assert.strictEqual(page.total, expected); assert(page.books.every(book => book.lang === lang));
        }
        const {catalogScope, catalogTarget} = require('../client/components/Library/catalogSearchModel');
        const filters = {lang:'ru', ext:'fb2', genre:'prose', sourceId:'own'};
        assert.deepStrictEqual(catalogScope({...filters, name:'Old author', page:'5', title:'*Old book'}), filters);
        assert.deepStrictEqual(catalogTarget('/author-details', {name:'Толстой'}, {...filters, name:'Old', page:5}),
            {path:'/author-details', query:{...filters, name:'Толстой'}});
        const routes = [];
        list.$router = {push:target => routes.push(target)}; list.search = {...filters};
        list.selectAuthor('Толстой'); list.selectSeries('Рассказы');
        for (const action of ['authorClick', 'seriesClick', 'bookInfo'])
            list.bookEvent({action, book:{_uid:'book', author:'Толстой', series:'Рассказы'}});
        assert.equal(routes.length, 5);
        for (const target of routes) assert.deepStrictEqual(catalogScope(target.query), filters, 'Book-list links carry the same scope as suggestions');
        const title = await service.suggest({query: 'Кост'});
        assert.strictEqual(title.groups.find(group => group.kind === 'title').items[0].book.title, 'Косточка');
        const ru = await service.browse({kind: 'author', filters: {lang: 'ru'}});
        assert.deepStrictEqual(ru.items.map(item => item.name), ['Толстой', 'Тургенев']);
        assert.strictEqual(ru.items[0].count, 2);
        assert.deepStrictEqual((await service.browse({kind: 'author', prefix: 'Тур'})).items.map(item => item.name), ['Тургенев']);
        assert.deepStrictEqual((await service.suggest({query: 'тол', filters: {sourceId: 'missing'}})).groups.flatMap(group => group.items), []);
        const typo = await service.suggest({query: 'толстйо', kind: 'author'});
        assert(typo.corrections.some(item => item.kind === 'author' && item.query === 'толстой'));
        const previous = await service.suggest({query: 'тол'});
        const selectIds = worker.dbSearcher.selectBookIds.bind(worker.dbSearcher);
        worker.dbSearcher.selectBookIds = async() => {throw new Error('Typeahead must not expand authors into all book IDs');};
        assert((await service.suggest({query: 'толс'})).groups.find(group => group.kind === 'author').items.length);
        worker.dbSearcher.selectBookIds = selectIds;
        const entity = await service.entity({kind: 'series', name: 'Рассказы'}, {readerProgress: {[title.groups.find(group => group.kind === 'title').items[0].book._uid]: {percent: 1}}});
        assert.strictEqual(entity.total, 2); assert.strictEqual(entity.read, 1); assert(entity.next);
        assert.strictEqual((await service.entity({kind: 'series', name: 'Рассказы'})).read, null, 'Public entity caches contain no profile progress');
        worker.libraryAssetGeneration++;
        assert.notStrictEqual(await service.suggest({query: 'тол'}), previous, 'Index replacement invalidates cached responses');
        await assert.rejects(service.browse({kind: 'title'}));
        await assert.rejects(service.suggest({query: 'a'.repeat(121)}));
        const authorRows = [{id: 100, name: 'Большой', value: 'большой', bookIds: [1], bookCount: 1, bookDelCount: 0},
            ...Array.from({length: 205}, (_, index) => ({id: 101 + index, name: `Большой Автор ${index}`, value: `большой автор ${index}`,
                bookIds: [1], bookCount: 1, bookDelCount: 0}))];
        await worker.db.insert({table: 'author', rows: authorRows});
        const split = await service.browse({kind: 'author', prefix: 'большой'});
        assert(split.groups.some(group => group.name === 'Большой'), 'An exact name remains selectable beside a larger prefix');
        assert(split.groups.some(group => group.prefix === 'большой а'), 'Refinement skips invisible whitespace-only steps');
        assert.strictEqual((await service.browse({kind: 'author', prefix: 'большой '})).total, 205, 'Trailing whitespace is part of the prefix');
    });
}

async function testSeriesUnreadVolume() {
    await fixture(async(service, worker) => {
        const options = {kind:'series', name:'Рассказы', includeFirstUnreadVolume:true};
        const guest = await service.entity(options);
        assert(!Object.hasOwn(guest,'firstUnreadVolume'));
        const [first, second] = guest.books.map(book => book._uid);
        const after = bookUid => service.entity({...options,afterBookUid:bookUid,limit:1});
        assert.strictEqual((await after(first)).next._uid,second);
        assert.strictEqual((await after(second)).next,null,'The last volume must not point back to the first unread one');
        const started = await service.entity(options,{readerProgress:{[first]:{percent:.59}}});
        assert.strictEqual(started.read,0);
        assert.strictEqual(started.started,true);
        const {progressPercent} = require('../client/components/Library/libraryModel');
        assert.deepStrictEqual([0,.001,.59,.995,.996,.999,1].map(progressPercent),[0,1,59,99,99,100,100]);
        const profile = {readerProgress:{[first]:{percent:.59}, [second]:{percent:1}}};
        const page = await service.entity({...options, page:2, limit:1}, profile);
        assert.strictEqual(page.books[0]._uid, second);
        assert.strictEqual(page.firstUnreadVolume, 1, 'An unfinished earlier page keeps the action on a finished volume');
        const filtered = {...options, filters:{lang:'ru'}};
        profile.readerProgress[first].percent = .999;
        assert.strictEqual((await service.entity(filtered, profile)).firstUnreadVolume, null);
        assert.strictEqual((await service.entity(filtered, profile)).hasUnreadBooks,false);
        profile.readerProgress[first].hidden = true;
        worker.readingListStore.getMetadataOverrides = async() => ({[first]:{serno:1.5}});
        assert.strictEqual((await service.entity(filtered, profile)).firstUnreadVolume, 1.5);
        worker.readingListStore.getMetadataOverrides = async() => ({[first]:{serno:0}});
        assert.strictEqual((await service.entity(filtered, profile)).firstUnreadVolume, null, 'Unnumbered volumes are outside the action');
        assert(!Object.hasOwn(await service.entity(options),'firstUnreadVolume'), 'Public cache must not retain profile progress');

        const restriction = {mode:'allow',genres:['sf']};
        worker.getSeriesBookList = async(name, query, access) => {
            assert.deepStrictEqual(query,{del:'0'});
            assert.strictEqual(access,restriction);
            return {books:[guest.books[1]]};
        };
        worker.readingListStore.setBooksRead = async(user, uids) => uids;
        const mark = bookUid => service.markSeriesUntil('reader',{name:options.name,bookUid},restriction);
        assert.deepStrictEqual(await mark(second),[second]);
        await assert.rejects(mark(first),/не указан номер в серии/);
    });
}

async function testSeriesResumeAfterSkippedVolumes() {
    const books = [1,2,3,4,5].map(n => ['Том '+n, 'Автор', 'Цикл', n === 3 ? 'en' : 'ru']);
    books.push(['Альманах', 'Автор', '', 'ru'], ['Другая история', 'Автор', 'Другой цикл', 'ru']);
    await fixture(async(service, worker) => {
        const options = {kind:'series', name:'Цикл', includeFirstUnreadVolume:true};
        const [one,two,three,four,five] = (await service.entity(options)).books.map(book => book._uid);
        const page = (readerProgress, extra = {}) => service.entity({...options, limit:1, ...extra}, {readerProgress});
        const next = async(...args) => (await page(...args)).next?._uid;
        const done = {percent:1, updatedAt:'2026-03-01T10:00:00Z'};
        const recent = {percent:.59, updatedAt:'2026-03-02T10:00:00Z'};
        assert.strictEqual(await next({[four]:recent}), four);
        const finished = await page({[four]:done});
        assert.strictEqual(finished.books[0]._uid, one);
        assert.strictEqual(finished.read, 1);
        assert.strictEqual(finished.firstUnreadVolume, 1);
        assert.strictEqual(finished.next._uid, five);
        assert.strictEqual(await next({[four]:{percent:1}}), five);
        assert.strictEqual(await next({[four]:{percent:.59}, [five]:{percent:1}}), four);
        assert.strictEqual((await page({[five]:{percent:1}})).next, null);
        assert.strictEqual((await page({[five]:done})).next, null, 'Do not wrap to a skipped volume');
        assert.strictEqual(await next({[two]:done, [four]:done}), five);
        assert.strictEqual(await next({[two]:recent, [four]:done}), two);
        assert.strictEqual(await next({[two]:{...recent,percent:1}, [three]:done}), four);
        assert.strictEqual(await next({[four]:done, [one]:{...recent,hidden:true},
            [two]:{...recent,relinkedTo:one}, [three]:{...recent,percent:0}}), five);
        assert.strictEqual(await next({[two]:done, [three]:recent}, {filters:{lang:'ru'}}), four);
        assert.strictEqual(await next({[two]:done, [three]:done}, {afterBookUid:two}), three);
        const author = {kind:'author',name:'Автор'};
        const first = (await page({}, author)).next;
        assert.strictEqual(first.title, 'Альманах');
        const continued = await page({[four]:done}, author);
        assert.strictEqual(continued.books[0].title, first.title);
        assert.strictEqual(continued.next?.title, 'Том 5', 'Continue from the author page stays in the active series');
        assert.strictEqual(await next({[four]:recent}, author), four);
        assert.strictEqual(await next({[two]:done}, {...author,filters:{lang:'ru'}}), four);
        assert.strictEqual(await next({[four]:done, [one]:{...recent,hidden:true}}, author), five);
        assert.strictEqual(await next({[five]:done}, author), undefined, 'Do not continue with a different cycle');
        assert.strictEqual(await next({[first._uid]:done}, author), (await service.entity(author)).books[1]._uid);
        assert.strictEqual((await service.entity(options)).next._uid, one);
        worker.readingListStore.getMetadataOverrides = async() => ({[three]:{serno:4.5,series:'  ЦИКЛ '}});
        assert.strictEqual(await next({[four]:done}), three);
        assert.strictEqual(await next({[four]:done}, author), three);
        worker.readingListStore.getMetadataOverrides = async() => ({[five]:{series:'Другой цикл'}});
        assert.strictEqual(await next({[four]:done}, author), undefined);
        worker.readingListStore.getMetadataOverrides = async() => ({[one]:{serno:0}, [two]:{serno:0}, [three]:{serno:0}});
        assert.strictEqual(await next({[two]:done}), three, 'Unnumbered books follow catalogue order');
        assert.strictEqual(await next({[two]:done}, author), three);
    }, books);
}

async function testReaderSeriesQueue() {
    const {loadClient} = require('./catalog-list-filter-tests');
    const {readerCompletion,queueNextVolume} = loadClient(require.resolve('../client/components/Reader/readerContinuation'));
    assert(readerCompletion(.998,{percent:.999}).finished);
    assert(!readerCompletion(1,{percent:1}).finished);
    assert(!readerCompletion(0,{percent:.998}).finished);
    for (const percent of [undefined, null, NaN, Infinity, '1', -1, 2]) {
        const partial = readerCompletion(.8, {percent});
        assert.deepStrictEqual(partial, {percent:.8, finished:false});
        assert(readerCompletion(partial.percent, {percent:1}).finished);
        const completed = readerCompletion(1, {percent});
        assert.deepStrictEqual(completed, {percent:1, finished:false});
        assert(!readerCompletion(completed.percent, {percent:1}).finished);
    }
    for (const flag of ['conflict','reset','generationMismatch','hidden','relinkedTo'])
        assert(!readerCompletion(.9,{percent:1,[flag]:true}).finished,flag);

    const config = {onlineReaderEnabled:true,profileAuthorized:true,currentUserId:'reader'};
    const source = {book:{series:'Цикл',serno:4},uid:'four',userId:'reader',generation:3,config};
    const next = {_uid:'five',ext:'fb2',serno:5};
    const calls = [];
    async function run({book = next, progress = {}, generation = 3, switchAt = '', current = true} = {}) {
        const api = {
            async catalogEntity(options, access) {
                assert.equal(access.userId,'reader');
                assert.deepStrictEqual(options,{kind:'series',name:'Цикл',limit:1});
                if (switchAt === 'catalog') current = false;
                return {read:1,next:book};
            },
            async getReaderState(uid, access) {
                assert(current);
                assert.equal(uid,'five');
                assert.equal(access.userId,'reader');
                if (switchAt === 'progress') current = false;
                return {progress,progressGeneration:generation};
            },
            async updateReaderProgress(uid, patch, access) {
                calls.push({uid,patch,userId:access.userId});
            },
        };
        await queueNextVolume(api,source,()=>current);
    }
    for (const progress of [{hidden:true},{relinkedTo:'replacement'},{revision:1},{updatedAt:'2026-02-01'},{percent:.5},{percent:1}])
        await run({progress});
    for (const book of [null,{...next,serno:1},{...next,_uid:'four'},{...next,ext:'doc'},{...next,_readerProgress:{percent:.2}}])
        await run({book});
    await run({switchAt:'catalog'});
    await run({switchAt:'progress'});
    await run({generation:4});
    assert.deepStrictEqual(calls,[]);
    await run();
    assert.deepStrictEqual(calls,[{uid:'five',userId:'reader',patch:{percent:0,baseRevision:0,generation:3}}]);
}

async function testCatalogDiscoveryCoalescedCache() {
    await fixture(async(service, worker) => {
        let calls = 0, release;
        const gate = new Promise(resolve => {release = resolve;});
        const one = service.cached('coalesced', async() => {calls++; await gate; return {ok: true};});
        const two = service.cached('coalesced', () => {throw new Error('Concurrent queries should share work');});
        release(); assert.deepStrictEqual(await one, await two); assert.strictEqual(calls, 1);
        let finish;
        const pending = service.cached('obsolete', () => new Promise(resolve => {finish = resolve;}));
        worker.libraryAssetGeneration++;
        const rejection = assert.rejects(pending, /Библиотека обновилась/); finish({old: true}); await rejection;
        assert(!service.cache.has('obsolete'), 'A response from an old catalog cannot enter the new cache');
    });
}

async function testTelegramShortSearchUsesActualIndexedCatalog() {
    await fixture(async(service,worker)=>{
        const TelegramBot=require('../server/core/TelegramBot'),user={id:'reader'},messages=[];
        worker.config={dataDir:os.tmpdir()};worker.readingListStore={findTelegramUser:async()=>user};
        worker.bookSearch=query=>worker.dbSearcher.bookSearch(query);
        worker.getCatalogDiscovery=()=>{throw new Error('The bot must not ask autocomplete to find a short title');};
        const bot=new TelegramBot(worker,{sleep:async()=>{}}),run={botId:'42',controller:new AbortController(),api:{call:async(method,data)=>{messages.push(data);}}};bot.run=run;
        try {
            const ctx={run,chatId:'101',userId:user.id};await bot.dispatch(ctx,user,'search',{query:'Ас'});
            assert(messages.at(-1).text.includes('Найдено: 1'));
            assert(messages.at(-1).reply_markup.inline_keyboard.flat().some(button=>button.text==='Ася'));
            await bot.dispatch(ctx,user,'search',{query:'Толст',kind:'author'});
            assert(messages.at(-1).text.includes('Найдено: 3'));
        }finally{bot.stop();}
    });
}
module.exports = {testCatalogLanguages, testCatalogDiscoveryIndexedSuggestionsAndScopedAlphabet, testSeriesUnreadVolume, testSeriesResumeAfterSkippedVolumes, testReaderSeriesQueue, testCatalogDiscoveryCoalescedCache,
    testTelegramShortSearchUsesActualIndexedCatalog};
if (require.main === module) (async() => {for (const test of Object.values(module.exports)) {await test(); console.log(test.name + ': OK');}})()
    .catch(error => {console.error(error); process.exitCode = 1;});
