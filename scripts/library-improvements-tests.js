const assert = require('assert');
const fs = require('fs-extra');
const path = require('path');
const os = require('os');
const {JembaDb} = require('jembadb');
const ReadingListStore = require('../server/core/ReadingListStore');
const {FolderIndexer, fingerprint} = require('../server/core/FolderIndexer');
const DbCreator = require('../server/core/DbCreator');
const DbSearcher = require('../server/core/DbSearcher');
const ImportWriteBudget = require('../server/core/ImportWriteBudget');

async function temporary(fn) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-library-improvements-'));
    try { await fn(dir); } finally { await fs.remove(dir); }
}
function fb2(title, number = 1) {
    return `<?xml version="1.0" encoding="UTF-8"?><FictionBook><description><title-info><genre>sf</genre><author><last-name>Петров</last-name><first-name>Иван</first-name></author><book-title>${title}</book-title><lang>ru</lang><sequence name="Пробная серия" number="${number}"/></title-info></description><body><section><p>Текст книги.</p></section></body></FictionBook>`;
}
async function testReadingAndAudioRevisionConflicts() {
    await temporary(async dir => {
        const store = new ReadingListStore({dataDir: dir});
        const {currentUser} = await store.getUsers();
        const uid = currentUser.id;
        const first = await store.updateReaderProgress(uid, 'book', {percent: 0.3, baseRevision: 0, updatedAt: '2099-01-01T00:00:00.000Z'});
        const [a, b] = await Promise.all([
            store.updateReaderProgress(uid, 'book', {percent: 0.5, baseRevision: first.revision, updatedAt: '2026-01-01T00:00:00.000Z'}),
            store.updateReaderProgress(uid, 'book', {percent: 0.8, baseRevision: first.revision, force: true}),
        ]);
        assert.strictEqual([a, b].filter(row => row.conflict).length, 1);
        assert.strictEqual((await store.getReaderState(uid, 'book')).progress.percent, 0.5);
        const position = await store.audioPosition(uid, 'book', 'voice-1', {chapter: 2, time: 43.5, rate: 1.25, baseRevision: 0});
        assert.strictEqual(position.revision, 1);
        assert.strictEqual((await store.audioPosition(uid, 'book', 'voice-1', {time: 5, baseRevision: 0})).conflict, true);
        const reopened = new ReadingListStore({dataDir: dir});
        assert.strictEqual((await reopened.audioPosition(uid, 'book', 'voice-1')).time, 43.5);
        assert.strictEqual((await reopened.audioPosition(uid, 'book', 'voice-2')).revision, 0);
        await store.setBooksRead(uid, ['book'], true);
        assert.strictEqual((await store.updateReaderProgress(uid, 'book', {percent: 0.6, baseRevision: a.revision})).conflict, true);
        const exported = await store.exportData(uid);
        const oldAudioRevision = (await store.audioPosition(uid, 'book', 'voice-1')).revision;
        await store.importData(uid, exported);
        assert.strictEqual((await store.audioPosition(uid, 'book', 'voice-1', {time: 10, baseRevision: oldAudioRevision})).conflict, true);
    });
}
async function testSeriesProgressAndShelfFlags() {
    await temporary(async dir => {
        const store = new ReadingListStore({dataDir:dir});
        const {id} = (await store.getUsers()).currentUser;
        const position = async uid => (await store.getReaderState(id,uid)).progress;
        assert.strictEqual((await position('fresh')).percent,0);
        await store.updateReaderProgress(id,'done',{percent:1,sectionId:'ch1',textSnippet:'Сохранённая позиция',baseRevision:0});
        await store.updateReaderProgress(id,'partial',{percent:.59,sectionId:'ch2',baseRevision:0});
        const saved = await position('done'), partial = await position('partial');
        const first = await store.createList(id,'Первая');
        const second = await store.createList(id,'Вторая');
        await store.setBookMembership(id, first.id, 'done', true);
        await store.addBooks(id, second.id, ['done','partial']);
        const counts = async() => {
            const lists = await store.getLists(id);
            return [first,second].map(shelf=>store.listStats(lists.find(row=>row.id === shelf.id)).readCount);
        };
        assert.deepStrictEqual(await counts(),[1,1]);
        const mark = (books,read) => store.setBooksRead(id,books,read);
        assert.strictEqual((await mark(['done','new'],true)).changedBooks,1);
        assert.strictEqual((await mark(['done','new'],true)).changedBooks,0);
        assert.deepStrictEqual(await position('done'),saved);
        assert.strictEqual((await mark(['done','partial','new','fresh'],false)).changedBooks,2);
        assert.deepStrictEqual(await position('partial'),partial);
        assert.deepStrictEqual(await counts(),[0,0]);
        await store.setBookRead(id,first.id,'done',true);
        assert.deepStrictEqual(await counts(),[1,1]);
        await store.setBookRead(id,second.id,'done',false);
        assert.deepStrictEqual(await counts(),[0,0]);
        await store.updateReaderProgress(id,'partial',{percent:1,baseRevision:partial.revision});
        assert.deepStrictEqual(await counts(),[0,1],'Finishing in the reader updates existing shelves');
        const books = ['partial','next','hidden'].map((_uid,i)=>({_uid,series:'Цикл',serno:i+1}));
        const worker = Object.assign(Object.create(require('../server/core/WebWorker').prototype), {
            readingListStore:store,
            getBookRecordByUid:async uid=>books.find(book=>book._uid===uid),
            getSeriesBookList:async (name,query)=>{assert.strictEqual(query.del,'0'); return {books};},
        });
        const reader = {id,readerProgress:{partial:{percent:.996},hidden:{percent:1,hidden:true}}};
        const context = {lists:[{books:[{bookUid:'partial',read:true},{bookUid:'hidden',read:true}]}]};
        const next = await worker.buildUnfinishedSeriesShelfV2(reader,8,context);
        assert.strictEqual(next.items[0]._uid,'next');
        assert.strictEqual(next.items[0].seriesRead,0);
        const continued = await worker.buildContinueReadingShelfV2(reader);
        assert.strictEqual(continued.items[0].discoveryReason,'Прогресс 99%');
    });
}
async function testUnavailableShelfProgress() {
    await temporary(async dir => {
        const store = new ReadingListStore({dataDir:dir});
        const {id} = (await store.getUsers()).currentUser;
        const shelf = await store.createList(id,'Недоступные книги');
        await store.addBooks(id,shelf.id,['hidden','old','missing']);
        const data = await store.load();
        data.users.find(user=>user.id===id).readerProgress = {
            hidden:{percent:1,hidden:true,revision:3},
            old:{percent:.65,relinkedTo:'new',revision:4},
            missing:{percent:.59,revision:5},
        };
        await store.save(data);
        const worker = Object.assign(Object.create(require('../server/core/WebWorker').prototype), {
            readingListStore:store, myState:'normal', db:{booksByUids:async()=>[]},
        });
        const {books} = await worker.getReadingList(id,shelf.id);
        const {progress} = require('../client/components/Library/libraryModel');
        assert.strictEqual(books.length,3);
        for (const book of books.slice(0,2)) {
            assert(book.unavailable);
            assert.strictEqual(book._readerProgress,null);
            assert(!Object.hasOwn(book,'percent'));
            assert.strictEqual(progress(book),null);
        }
        assert.strictEqual(books[1].revision,4);
        assert.strictEqual(progress(books[2]),.59);
        assert.strictEqual(progress({unavailable:true,hidden:true,percent:1}),null);
        assert.strictEqual(progress({unavailable:true,relinkedTo:'new',percent:.65}),null);
    });
}
async function testReaderBookReplacement() {
    await temporary(async dir => {
        const store = new ReadingListStore({dataDir: dir});
        const {currentUser} = await store.getUsers();
        const uid = currentUser.id;
        const other = await store.createUser({name: 'Другой читатель'});
        const worker = Object.create(require('../server/core/WebWorker').prototype);
        worker.checkMyState = () => {};
        worker.readingListStore = store;
        worker.getBookRecordByUid = async bookUid => bookUid === 'new' || bookUid === 'occupied'
            ? {_uid: bookUid, title: 'Книга', author: 'Автор', ext: 'fb2'}
            : bookUid === 'epub'
                ? {_uid: 'epub', title: 'Книга EPUB', author: 'Автор EPUB', ext: 'epub'}
                : bookUid === 'pdf'
                    ? {_uid: 'pdf', title: 'Книга PDF', ext: 'pdf'}
                    : null;
        const source = await store.updateReaderProgress(uid, 'missing', {percent: 0.52, sectionId: 'old-section',
            pageIndex: 52, textOffset: 8000, textSnippet: 'Место чтения',
            bookTitle: 'Старая книга', bookAuthor: 'Старый автор', bookSeries: 'Старая серия', bookExt: 'fb2', baseRevision: 0});
        await store.addReaderBookmark(uid, 'missing', {title: 'Закладка', note: 'Сохранить заметку', percent: 0.4, sectionId: 'old-section'});
        await store.audioPosition(uid, 'missing', 'voice', {chapter: 2, time: 43, baseRevision: 0});
        const shelf = await store.createList(uid, 'Избранная полка');
        await store.setBookMembership(uid, shelf.id, 'missing', true, {title: 'Старая книга', author: 'Старый автор', ext: 'fb2'});
        // A pre-sync shelf could have a read flag alongside an unfinished position.
        const legacy = await store.load();
        legacy.lists.find(row => row.id === shelf.id).books[0].read = true;
        await store.save(legacy);
        await store.updateReaderProgress(other.id, 'missing', {percent: 0.2, baseRevision: 0});
        await store.updateReaderProgress(uid, 'occupied', {percent: 0.1, baseRevision: 0});
        {
            const {user} = await store.resolveUser(uid);
            const libBefore = await worker.getUserReadingLibrary(user, {state: 'all'});
            const unavailableItem = libBefore.items.find(book => book.bookUid === 'missing');
            assert.strictEqual(unavailableItem.unavailable, true);
            assert.strictEqual(unavailableItem.title, 'Старая книга');
            assert.strictEqual(unavailableItem.author, 'Старый автор');
            assert.strictEqual(unavailableItem.series, 'Старая серия');
            assert.strictEqual(unavailableItem.ext, 'fb2');
        }
        await assert.rejects(() => worker.relinkReaderBook(uid, 'missing', 'pdf', source.revision), /FB2/);
        await assert.rejects(() => worker.relinkReaderBook(uid, 'new', 'occupied', 0), /доступна/);
        await assert.rejects(() => worker.relinkReaderBook(uid, 'missing', 'new', source.revision + 1), /изменился/);
        await assert.rejects(() => worker.relinkReaderBook(uid, 'missing', 'occupied', source.revision), /уже есть/);
        const [first, second] = await Promise.allSettled([
            worker.relinkReaderBook(uid, 'missing', 'new', source.revision),
            worker.relinkReaderBook(uid, 'missing', 'new', source.revision),
        ]);
        assert.strictEqual(first.status, 'fulfilled');
        assert.strictEqual(second.status, 'rejected');
        const reopened = new ReadingListStore({dataDir: dir});
        const state = await reopened.getReaderState(uid, 'new');
        assert.strictEqual(state.progress.percent, 0.52);
        assert.strictEqual(state.progress.textSnippet, 'Место чтения');
        assert.strictEqual(state.progress.bookTitle, 'Книга');
        assert.strictEqual(state.progress.sectionId, '');
        assert.strictEqual(state.progress.pageIndex, 0);
        assert.strictEqual(state.progress.textOffset, -1);
        assert.strictEqual(state.bookmarks[0].note, 'Сохранить заметку');
        assert.strictEqual(state.bookmarks[0].percent, 0.4);
        assert.strictEqual(state.bookmarks[0].sectionId, '');
        assert.strictEqual((await reopened.getReaderState(uid, 'missing')).progress.relinkedTo, 'new');
        const stale = await reopened.updateReaderProgress(uid, 'missing', {percent: 0.8, hidden: false, force: true});
        assert.strictEqual(stale.conflict, true);
        assert.strictEqual((await reopened.getReaderState(other.id, 'missing')).progress.percent, 0.2);
        assert.strictEqual((await reopened.audioPosition(uid, 'missing', 'voice')).revision, 0);
        assert.strictEqual((await reopened.audioPosition(uid, 'new', 'voice')).time, 43);
        const relinkedShelf = (await reopened.load()).lists.find(row => row.id === shelf.id);
        assert.deepStrictEqual(relinkedShelf.books.map(entry => ({bookUid: entry.bookUid, read: entry.read})), [{bookUid: 'new', read: true}]);
        assert.strictEqual((await reopened.getList(uid, shelf.id)).books[0].read,false,'Reader position takes precedence over a stale shelf flag');
        const {user} = await reopened.resolveUser(uid);
        const library = await worker.getUserReadingLibrary(user, {state: 'all'});
        assert.strictEqual(library.counters.all, 2);
        assert.deepStrictEqual(library.items.map(book => book.bookUid).sort(), ['new', 'occupied']);
        assert.strictEqual(library.items.find(book => book.bookUid === 'new').revision, 1);
        const epubSource = await store.updateReaderProgress(uid, 'missing-epub', {percent: 0.35, baseRevision: 0});
        const epubMoved = await worker.relinkReaderBook(uid, 'missing-epub', 'epub', epubSource.revision);
        assert.strictEqual(epubMoved.bookUid, 'epub');
        assert.strictEqual(epubMoved.progress.percent, 0.35);
        await store.updateReaderProgress(uid, 'another-missing', {baseRevision: 0});
        worker.getBookRecordByUid = async bookUid => bookUid === 'notes-only' ? {ext: 'fb2'} : null;
        await store.addReaderBookmark(uid, 'notes-only', {note: 'Не перезаписывать'});
        await assert.rejects(() => worker.relinkReaderBook(uid, 'another-missing', 'notes-only', 1), /закладки/);
    });
}

async function testFolderIncrementalSearchAndSmartShelves() {
    await temporary(async dir => {
        const library = path.join(dir, 'library');
        await fs.ensureDir(library);
        await fs.writeFile(path.join(library, 'a.fb2'), fb2('Начало пути').replace('<genre>sf</genre>', '<genre>sf</genre><genre>sf</genre>'));
        await fs.writeFile(path.join(library, 'b.fb2'), fb2('Приключения волшебника', 2));
        const config = {dataDir: path.join(dir, 'first'), inpxFilterFile: path.join(dir, 'no-filter.json'),
            libDir: library, dbVersion: 1, dbCacheSize: 10, fullOptimization: false,
            librarySources: [{id: 'own', name: 'Свои книги', type: 'folder', libDir: library, enabled: true}]};
        await fs.ensureDir(config.dataDir);
        const db = new JembaDb();
        await db.lock({dbPath: path.join(config.dataDir, 'db'), create: true});
        let uid, bookId;
        try {
            await new DbCreator(config).run(db, () => {});
            await db.openAll();
            const rows = await db.select({table: 'book'});
            const [genre] = await db.select({table:'genre'});
            assert.deepStrictEqual(genre.bookIds, rows.map(book => book.id), 'Repeated fields add one posting per book');
            uid = rows.find(book => book.title.includes('волшебника'))._uid;
            bookId = rows.find(book => book._uid === uid).id;
            const searcher = new DbSearcher(config, db);
            await searcher.init();
            try {
                assert.strictEqual((await searcher.bookSearch({title: 'волшебник', del: '0'})).totalFound, 1);
                assert.strictEqual((await searcher.search('title', {title: 'вoлшебник', del: '0'})).totalFound, 1);
                assert.strictEqual((await searcher.search('author', {author: 'Иван', del: '0'})).totalFound, 1, 'Author word matching must survive the coauthor filter');
                const date = rows[0].date;
                assert.strictEqual((await searcher.bookSearch({genre: 'adv,sf', date: `${date},${date}`, librate: '0,5'})).totalFound, 2);
                assert.strictEqual((await searcher.bookSearch({genre: 'adv'})).totalFound, 0);
                const worker = Object.create(require('../server/core/WebWorker').prototype);
                worker.checkMyState = () => {};
                worker.config = config; worker.db = db; worker.dbSearcher = searcher;
                worker.readingListStore = new ReadingListStore(config);
                const {currentUser} = await worker.readingListStore.getUsers();
                const shelf = await worker.createReadingList(currentUser.id, 'Волшебники', 'opds', {title: 'волшебник', unreadOnly: true});
                const populated = await worker.getReadingList(currentUser.id, shelf.list.id);
                assert.strictEqual(populated.books.length, 1);
                assert.strictEqual(populated.list.bookCount, 1);
                assert.strictEqual(populated.books[0]._readerProgress, null);
                await worker.readingListStore.updateReaderProgress(currentUser.id, uid, {percent: 0.2, baseRevision: 0});
                const continued = await worker.getReadingList(currentUser.id, shelf.list.id);
                assert.deepStrictEqual(continued.books[0]._readerProgress, {percent: 0.2, started: true});
                const other = await worker.readingListStore.createUser({name: 'Другой читатель'});
                const shared = await worker.getReadingList(other.id, shelf.list.id, {allowForeign: true});
                assert.strictEqual(shared.books[0]._readerProgress, null, 'Reading position belongs to the viewer, not the shelf owner');
                const marked = await worker.setReadingListBookRead(currentUser.id, shelf.list.id, uid, true);
                assert.strictEqual(marked.list.bookCount, 0, 'Marking read immediately refreshes an unread smart shelf');
                assert.strictEqual((await worker.getReadingList(currentUser.id, shelf.list.id)).books.length, 0);
                const exported = await worker.readingListStore.exportData(currentUser.id);
                assert.strictEqual(exported.lists[0].filters.unreadOnly, true);
                await assert.rejects(() => worker.readingListStore.addBooks(currentUser.id, shelf.list.id, [uid]), /фильтрами/);
            } finally { await searcher.close(); }
        } finally { await db.unlock(); }
        const before = await fingerprint(config.librarySources[0]);
        await fs.remove(path.join(library, 'a.fb2'));
        await fs.writeFile(path.join(library, 'b.fb2'), fb2('Возвращение волшебника', 2));
        await fs.writeFile(path.join(library, 'c.fb2'), fb2('Последняя дорога', 3));
        assert.notStrictEqual(await fingerprint(config.librarySources[0]), before);
        const nextConfig = {...config, dataDir: path.join(dir, 'second')};
        await fs.copy(path.join(config.dataDir, 'db', 'book'), path.join(nextConfig.dataDir, 'db', 'book'));
        const next = new JembaDb();
        await next.lock({dbPath: path.join(nextConfig.dataDir, 'db')});
        try {
            await new DbCreator(nextConfig).run(next, () => {});
            await next.openAll();
            const rows = await next.select({table: 'book'});
            assert.strictEqual(rows.length, 2);
            assert.strictEqual(rows.find(book => book._uid === uid).id, bookId);
            assert.strictEqual(rows.find(book => book._uid === uid).title, 'Возвращение волшебника');
            const changes = (await next.select({table: 'config', where: "@@id('indexUpdate')"}))[0].value;
            assert.strictEqual(changes.incremental, true);
            assert.strictEqual(changes.recordsChanged, 2);
            assert.strictEqual(changes.recordsRemoved, 1);
            const indexer = new FolderIndexer(nextConfig.librarySources[0], nextConfig);
            const records = [];
            await indexer.parse('', async() => {}, async chunk => records.push(...chunk));
            assert.strictEqual(records.find(book => book._uid === uid).title, 'Возвращение волшебника');
        } finally { await next.unlock(); }
    });
}
async function testBatchDownloadScopeAndArchive() {
    await temporary(async dir => {
        const batch = require('../server/core/BatchDownload');
        const book = path.join(dir, 'book.fb2'); await fs.writeFile(book, fb2('ZIP'));
        const worker = {config: {tempDir: dir, bookPathStatic: '/book'}, checkMyState() {},
            readingListStore: {getList: async() => ({books: [{bookUid: 'one'}]})},
            getReadingList: async(user, id) => { assert.strictEqual(user, 'owner'); assert.strictEqual(id, 'own-list'); return {books: [{_uid: 'one'}]}; },
            getPreparedBookFile: async uid => { assert.strictEqual(uid, 'one'); return {rawFile: book, book: {title: '../ZIP', author: 'Автор', series: '../../Серия', ext: 'fb2'}}; }};
        const result = await batch.create(worker, 'owner', {listId: 'own-list'});
        assert.strictEqual(result.count, 1);
        const token = result.url.split('/').pop();
        const archive = new (require('../server/core/ZipReader'))();
        await archive.open(path.join(dir, `batch-${token}.zip`));
        try {
            const names = Object.values(archive.entries).map(entry => entry.name);
            assert.strictEqual(names.length, 1);
            assert.ok(!names[0].split('/').includes('..'));
            assert.ok((await archive.extractToBuf(names[0])).toString().includes('<book-title>ZIP</book-title>'));
        } finally { await archive.close(); }
        await assert.rejects(() => batch.create(worker, 'owner', {bookUids: Array(201).fill('one')}), /200/);
        const app = require('express')();
        app.use((req, res, next) => { if (req.query.identity) req.profileAccessIdentity = {user: {id: req.query.identity}}; next(); });
        batch.register(app, worker.config);
        const server = require('http').createServer(app);
        await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
        try {
            const url = `http://127.0.0.1:${server.address().port}`;
            assert.strictEqual((await fetch(url + result.url)).status, 200);
            assert.strictEqual((await fetch(url + result.url + '?identity=other')).status, 403);
            assert.strictEqual((await fetch(url + '/book/batch/unknown')).status, 404);
        } finally { await new Promise(resolve => server.close(resolve)); }
    });
}
async function testFolderBootAndFailedRefreshKeepsIndex() {
    await temporary(async dir => {
        const config = {...require('../server/config/base'), dataDir: path.join(dir, 'data'), libDir: path.join(dir, 'library'),
            tempDir: path.join(dir, 'tmp'), publicFilesDir: path.join(dir, 'public'), bookDir: path.join(dir, 'cache'),
            coverDir: path.join(dir, 'covers'), inpxFilterFile: path.join(dir, 'no-filter'), queryCacheEnabled: false,
            librarySources: [{id: 'own', name: 'Свои', type: 'folder', libDir: path.join(dir, 'library')}]};
        await Promise.all([config.dataDir, config.libDir, config.tempDir, config.bookDir, config.coverDir].map(folder => fs.ensureDir(folder)));
        await fs.writeFile(path.join(config.libDir, 'one.fb2'), fb2('Первая книга'));
        await require('../server/core/LibrarySources').resolveLibrarySources(config);
        const worker = Object.create(require('../server/core/WebWorker').prototype);
        let state = {};
        worker.config = config;
        worker.wState = {set:patch => {state = {...state, ...patch};}, get:() => state};
        worker.logServerStats = () => {};
        worker.inpxHashCreator = new (require('../server/core/InpxHashCreator'))(config);
        const readBooks = async() => worker.db.booksByIds(await worker.db.catalogueBookIds());
        try {
            const boot = new AbortController();
            const setState = worker.wState.set;
            worker.wState.set = patch => {
                setState(patch);
                if (patch.job === 'load inpx') boot.abort();
            };
            await worker.loadOrCreateDb(false, 0, boot.signal);
            assert.strictEqual(boot.signal.aborted, true);
            assert.strictEqual(worker.db, undefined);
            assert.deepStrictEqual(await fs.readdir(config.dataDir), [], 'Aborting startup cleans the unpublished index');
            worker.wState.set = setState;

            await worker.loadOrCreateDb();
            assert.strictEqual(worker.myState, 'normal');
            const [first] = await readBooks();
            const original = worker.db;

            await fs.writeFile(path.join(config.libDir, 'one.fb2'), fb2('Первое новое название'));
            await fs.writeFile(path.join(config.libDir, 'two.fb2'), fb2('Вторая книга'));
            const refresh = worker.recreateDb();
            assert.strictEqual(worker.recreateDb(), refresh, 'Concurrent rebuild requests join one job');
            assert.strictEqual(worker.db, original);
            assert.deepStrictEqual(await worker.getIndexStatus().then(({ready, updating}) => ({ready, updating})), {ready:true, updating:true});
            assert.strictEqual((await readBooks()).length, 1);
            await refresh;
            const books = await readBooks();
            assert.strictEqual(books.length, 2);
            const updated = books.find(book => book.file === first.file);
            assert.strictEqual(updated._uid, first._uid);
            assert.strictEqual(updated.id, first.id);
            assert.strictEqual(updated.title, 'Первое новое название');
            assert.strictEqual((await worker.dbConfig()).indexUpdate.recordsChanged, 2);

            const activeDb = worker.db, generation = worker.libraryAssetGeneration;
            await fs.writeFile(path.join(config.libDir, 'broken.fb2'), 'broken XML');
            await worker.recreateDb();
            assert.strictEqual(worker.myState, 'normal');
            assert.strictEqual(worker.db, activeDb);
            assert.strictEqual(worker.libraryAssetGeneration, generation);
            assert.strictEqual((await readBooks()).length, 2, 'A failed refresh keeps the old working catalog');
            assert.strictEqual((await worker.getIndexStatus()).updating, false);
            assert.deepStrictEqual((await fs.readdir(config.dataDir)).filter(name => name.startsWith('db.')), []);
            await fs.remove(path.join(config.libDir, 'broken.fb2'));

            const dbPath = path.join(config.dataDir, 'db');
            const open = worker.openCatalogue.bind(worker);
            let failPublication = true;
            worker.openCatalogue = async file => {
                if (file === dbPath && failPublication) {
                    failPublication = false;
                    throw new Error('test: failed to reopen staged index');
                }
                return open(file);
            };
            await fs.writeFile(path.join(config.libDir, 'three.fb2'), fb2('Третья книга'));
            await worker.recreateDb();
            assert.strictEqual(failPublication, false);
            assert.strictEqual((await worker.getIndexStatus()).ready, true);
            assert.strictEqual((await readBooks()).length, 2, 'Reopen failure rolls back the directory swap');
            delete worker.openCatalogue;

            await worker.dbSearcher.close(); worker.dbSearcher = null; await worker.closeDb();
            await fs.move(dbPath, path.join(config.dataDir, 'db.previous'));
            await worker.loadOrCreateDb();
            assert.strictEqual((await readBooks()).length, 2, 'Startup recovers the previous index and serves it immediately');
            await worker.indexStartupCheck;
            assert.strictEqual((await readBooks()).length, 3, 'Startup schedules a rebuild when the source changed');
            const damagedTable = worker.db.nativeCatalogue ? 'lookup.redb' : path.join('title','state');
            await worker.dbSearcher.close(); worker.dbSearcher = null; await worker.closeDb();
            await fs.writeFile(path.join(dbPath,damagedTable), '0');
            await worker.loadOrCreateDb();
            const restored = await readBooks();
            assert.strictEqual(restored.length, 3, 'A damaged auxiliary table triggers a full rebuild');
            assert.strictEqual(restored.find(book => book.file === first.file)._uid, first._uid, 'Recovery retains previous book identity');
            assert.strictEqual((await worker.dbConfig()).indexUpdate.incremental, false);
        } finally {
            if (worker.dbSearcher) await worker.dbSearcher.close();
            await worker.closeDb();
        }
    });
}
async function testFolderEpubAndConcurrentChanges() {
    await temporary(async dir => {
        const library = path.join(dir, 'library', 'nested');
        await fs.ensureDir(library);
        const file = path.join(library, 'sample.epub');
        const zip = new (require('yazl').ZipFile)();
        const complete = require('stream/promises').pipeline(zip.outputStream, fs.createWriteStream(file));
        zip.addBuffer(Buffer.from('<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>'), 'META-INF/container.xml');
        zip.addBuffer(Buffer.from('<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Истории путешественника</dc:title><dc:creator>Анна Петрова</dc:creator><dc:language>ru</dc:language></metadata></package>'), 'book.opf');
        zip.end(); await complete;
        const source = {id: 'own', name: 'Свои', type: 'folder', libDir: path.join(dir, 'library')};
        const config = {dataDir: path.join(dir, 'data'), librarySources: [source], inpxFilterFile: path.join(dir, 'no-filter'),
            dbVersion: 14, dbCacheSize: 10, fullOptimization: false};
        const records = [];
        await new FolderIndexer(source, config).parse('', async() => {}, async chunk => records.push(...chunk));
        assert.strictEqual(records[0].title, 'Истории путешественника');
        assert.strictEqual(records[0].author, 'Анна Петрова');
        assert.strictEqual(records[0].lang, 'ru');
        assert.strictEqual(records[0].folder, 'nested');
        const db = new JembaDb();
        await db.lock({dbPath: path.join(config.dataDir, 'db'), create: true});
        try {
            let changed = false;
            await assert.rejects(() => new DbCreator(config).run(db, state => {
                if (state.job === 'sort' && !changed) {
                    changed = true;
                    require('fs').writeFileSync(path.join(library, 'late.fb2'), fb2('Добавлено во время индексации'));
                }
            }), /изменились во время индексации/);
        } finally { await db.unlock(); }
    });
}
// Сервер ищет название по словам, а списки повторно фильтруют книги каждой строки. Если правила
// расходятся, строка без книг исчезает и первая страница («Волчья стая» раньше «Стая») пустеет.
async function testTitleWordMatchesSurviveListFilters() {
    await temporary(async dir => {
        const library = path.join(dir, 'library');
        await fs.ensureDir(library);
        await fs.writeFile(path.join(library, 'a.fb2'), fb2('Волчья стая'));
        await fs.writeFile(path.join(library, 'b.fb2'), fb2('Стая', 2));
        await fs.writeFile(path.join(library, 'c.fb2'), fb2('Солярис', 3));
        const config = {dataDir: path.join(dir, 'data'), inpxFilterFile: path.join(dir, 'no-filter.json'),
            libDir: library, dbVersion: 1, dbCacheSize: 10, fullOptimization: false,
            librarySources: [{id: 'own', name: 'Свои книги', type: 'folder', libDir: library, enabled: true}]};
        await fs.ensureDir(config.dataDir);
        const db = new JembaDb();
        await db.lock({dbPath: path.join(config.dataDir, 'db'), create: true});
        try {
            await new DbCreator(config).run(db, () => {});
            await db.openAll();
            const searcher = new DbSearcher(config, db);
            await searcher.init();
            try {
                const opds = Object.create(require('../server/core/opds/BasePage').prototype);
                for (const offset of [0, 1]) {
                    const query = {title: 'стая', del: '0', limit: 1, offset};
                    const result = await searcher.search('title', query);
                    assert.strictEqual(result.totalFound, 2);
                    assert.strictEqual(opds.filterBooks(result.found[0].books, query).length, 1,
                        `OPDS must keep the books of title "${result.found[0].title}"`);
                    const web = require('./catalog-list-filter-tests').createWebList();
                    web.search = query;
                    assert.strictEqual(web.filterBooks(result.found[0].books).length, 1,
                        `Web must keep the books of title "${result.found[0].title}"`);
                }
            } finally { await searcher.close(); }
        } finally { await db.unlock(); }
    });
}

async function testImportWriteBudget() {
    const deltas = new Map();
    const table = {tableRowsFile:{deltas}, fileError:''};
    const budget = new ImportWriteBudget({table:new Map([['book',table]])}, 'book', true);
    budget.limit = 64;
    const delta = {blockRows:[[1,'книга']], blockIndex:[[1,1]], blockList:[]};
    deltas.set(1,delta);
    assert.strictEqual(budget.pendingBytes(),42);
    await budget.wait();

    delta.blockRows.push([1,'Ю'.repeat(16)]);
    assert.strictEqual(budget.pendingBytes(),74, 'An existing delta can grow during defragmentation');
    let resumed = false;
    const waiting = budget.wait().then(() => {resumed = true;});
    await new Promise(resolve => setImmediate(resolve));
    assert.strictEqual(resumed,false);
    deltas.delete(1);
    await waiting;
    assert.strictEqual(budget.pendingBytes(),0);

    deltas.set(2,{blockRows:[], blockIndex:[[1,0],[2,0]], blockList:[[1,1],[2,1]]});
    const failed = budget.wait();
    table.fileError = 'test: save failed';
    await assert.rejects(failed, /test: save failed/);
}

async function testOverviewPinnedShelvesAreOrderedBoundedAndPrivate() {
    await temporary(async dir => {
        const store = new ReadingListStore({dataDir:dir, adminPassword:'local-overview-fixture-password'});
        const owner = await store.createUser({name:'Читатель', login:'reader', passwordHash:'fixture-password-hash'});
        const other = await store.createUser({name:'Второй читатель'});
        const smart = await store.createList(owner.id, 'Умная', 'private', {genre:'sf', unreadOnly:true});
        const ordinary = await store.createList(owner.id, 'Обычная', 'opds');
        await store.setListVisibility(owner.id, ordinary.id, 'opds', {pinned:true, grouping:'authors'});
        const empty = await store.createList(owner.id, 'Пустая');
        const foreign = await store.createList(other.id, 'Чужая', 'opds');
        for (const uid of ['missing','deleted',...Array.from({length:12},(_,i)=>String(i))])
            await store.setBookMembership(owner.id, ordinary.id, uid, true);
        await store.updateReaderProgress(owner.id, '0', {percent:1});

        const worker = Object.assign(Object.create(require('../server/core/WebWorker').prototype), {
            readingListStore:store, myState:'normal', libraryAssetGeneration:1,
        });
        const token = worker.createProfileSession(owner.id);
        await assert.rejects(worker.getOverviewPinnedShelves(owner.id,''), /need_profile_login/);
        await assert.rejects(worker.getOverviewPinnedShelves('missing-profile',token), /need_profile_login/);
        await assert.rejects(worker.setOverviewPinnedShelves(owner.id,token,[foreign.id]), /в вашем профиле/);
        await assert.rejects(worker.setOverviewPinnedShelves(owner.id,token,[ordinary.id,ordinary.id]), /не повторяться/);
        await assert.rejects(worker.setOverviewPinnedShelves(owner.id,token,Array(9).fill(ordinary.id)), /до 8/);

        const order = [smart.id, empty.id, ordinary.id];
        assert.deepStrictEqual(await worker.setOverviewPinnedShelves(owner.id, token, order), {shelfIds:order,maxShelves:8});
        const rows = Array.from({length:12},(_,i)=>({_uid:String(i),title:'Книга '+i,del:0}));
        let ordinaryReads = 0, smartReads = 0;
        worker.db = {esc:JSON.stringify, select:async options => {
            assert.strictEqual(options.table,'book');
            assert.match(options.where,/missing/);
            ordinaryReads++;
            return [{_uid:'deleted',del:1}, ...rows.slice().reverse()];
        }};
        worker.dbSearcher = {bookSearch:async query => {
            assert.strictEqual(query.genre,'sf');
            assert.strictEqual(query.del,'0');
            assert.strictEqual(query.limit,256);
            smartReads++;
            return {found:rows};
        }};
        const result = await worker.getOverviewPinnedShelves(owner.id, token);
        assert.strictEqual(ordinaryReads,1);
        assert.strictEqual(smartReads,1);
        assert.deepStrictEqual(result.shelfIds,order);
        assert.deepStrictEqual(result.shelves.map(item=>[item.title,item.smart,item.books.map(book=>book._uid)]), [
            ['Умная',true,['1','2','3','4','5','6','7','8']],
            ['Пустая',false,[]],
            ['Обычная',false,['0','1','2','3','4','5','6','7']],
        ]);
        assert.strictEqual(result.shelves[2].books[0]._readerProgress.percent,1);

        const snapshot = await store.exportData(owner.id);
        assert.deepStrictEqual(snapshot.user.overviewShelfNames,['Умная','Пустая','Обычная']);
        await store.importData(other.id,snapshot);
        const restored = await store.getOverviewShelfState(other.id,true);
        assert.deepStrictEqual(restored.pinned.map(item=>item.name),snapshot.user.overviewShelfNames);
        assert(restored.shelfIds.every(id=>!order.includes(id)));
        assert.deepStrictEqual((await store.getList(owner.id,ordinary.id)).opds,{pinned:true,grouping:'authors'});

        worker.dbSearcher.bookSearch = async() => {worker.libraryAssetGeneration++; return {found:rows};};
        await assert.rejects(worker.getOverviewPinnedShelves(owner.id,token), {code:'INPX_LIBRARY_CHANGED'});
        worker.dbSearcher.bookSearch = async() => {
            await store.deleteList(owner.id, empty.id);
            return {found:rows};
        };
        await assert.rejects(worker.getOverviewPinnedShelves(owner.id,token), {code:'INPX_LIBRARY_CHANGED'});
        assert.deepStrictEqual((await store.getOverviewShelfState(owner.id)).shelfIds,[smart.id,ordinary.id]);
        worker.dbSearcher.bookSearch = async() => {
            worker.closeProfileSession(token);
            return {found:rows};
        };
        await assert.rejects(worker.getOverviewPinnedShelves(owner.id,token), /need_profile_login/);
        const controller = require('../server/controllers/WebSocketController').prototype;
        assert.strictEqual(controller.isCsrfProtectedAction('set-overview-pinned-shelves'),true);
    });
}

async function testCatalogRandomBookRespectsFiltersUnreadAndExclusions() {
    const CatalogDiscovery = require('../server/core/CatalogDiscovery');
    const rows = [
        {id: 1, _uid: 'u1', title: 'Сказка', author: 'Автор', genre: 'children', ext: 'fb2', del: 0, librate: 5},
        {id: 2, _uid: 'u2', title: 'Космос', author: 'Автор', genre: 'sf', ext: 'epub', del: 0, librate: 4},
        {id: 3, _uid: 'u3', title: 'Удалена', author: 'Автор', genre: 'sf', ext: 'fb2', del: 1, librate: 5},
    ];
    const byId = new Map(rows.map(row => [row.id, row]));
    const worker = {
        db: {
            catalogueBookIds: async() => [1, 2, 3],
            booksByIds: async(ids) => ids.map(id => byId.get(id)).filter(Boolean),
        },
        dbSearcher: {
            selectBookIds: async(query) => rows
                .filter(row => !row.del && (!query.ext || query.ext.split('|').includes(row.ext)) && (!query.genre || row.genre === query.genre)
                    && (!query.librate || query.librate.split(',').includes(String(row.librate)))
                    && (!query.date || (row.date >= query.date.split(',')[0] && row.date <= query.date.split(',')[1])))
                .map(row => row.id),
        },
        applyMetadataOverridesToSearchResult: async(res) => res,
    };
    const discovery = new CatalogDiscovery(worker);
    const epubPick = await discovery.randomBook({filters: {ext: 'epub'}}, null, null);
    assert.strictEqual(epubPick.book._uid, 'u2');
    assert.strictEqual(epubPick.totalCandidates, 1);
    rows[0].date = '2026-10-10';
    rows[1].date = '2026-10-11';
    const rated = await discovery.randomBook({filters: {ext:'fb2,epub', librate:5}}, null, null);
    assert.strictEqual(rated.totalCandidates, 1);
    assert.strictEqual(rated.book._uid, 'u1');
    const recent = await discovery.randomBook({filters: {ext:'fb2|epub', librate:4, date:'2026-10-11,2026-10-11'}}, null, null);
    assert.strictEqual(recent.totalCandidates, 1);
    assert.strictEqual(recent.book._uid, 'u2');

    const unreadPick = await discovery.randomBook(
        {unreadOnly: true},
        {readerProgress: {u2: {percent: 1, hidden: false}}},
        null,
    );
    assert.strictEqual(unreadPick.book._uid, 'u1');

    const excludedPick = await discovery.randomBook({filters: {ext: 'epub'}, excludeUids: ['u2']}, null, null);
    assert.strictEqual(excludedPick.book, null);

    const restrictedPick = await discovery.randomBook({}, null, {mode: 'allow', genres: ['children'], child: true});
    assert.strictEqual(restrictedPick.book._uid, 'u1');

    // Regression: rare unread match beyond 20,000 candidates (1 unread of 20,001) must still be discovered
    const largeRows = Array.from({length: 20001}, (_, index) => ({
        id: index + 1,
        _uid: index === 20000 ? 'u-rare' : `u-read-${index}`,
        title: `Книга ${index}`,
        author: 'Автор',
        genre: 'sf',
        ext: 'fb2',
        del: 0,
        librate: 5,
    }));
    const largeById = new Map(largeRows.map(row => [row.id, row]));
    const largeProgress = {};
    for (const row of largeRows) {
        if (row._uid !== 'u-rare')
            largeProgress[row._uid] = {percent: 1, hidden: false};
    }
    const largeDiscovery = new CatalogDiscovery({
        db: {
            catalogueBookIds: async() => largeRows.map(row => row.id),
            booksByIds: async(ids) => ids.map(id => largeById.get(id)).filter(Boolean),
        },
        dbSearcher: {
            selectBookIds: async() => largeRows.map(row => row.id),
        },
        applyMetadataOverridesToSearchResult: async(res) => res,
    });
    for (let attempt = 0; attempt < 3; attempt++) {
        const rarePick = await largeDiscovery.randomBook({unreadOnly: true}, {readerProgress: largeProgress}, null);
        assert.strictEqual(rarePick.book?._uid, 'u-rare');
    }
}

async function testShareLinksHttpGenreFilterAndRangeQuota() {
    const express = require('express');
    const http = require('http');
    const zlib = require('zlib');
    const ShareLinksStore = require('../server/core/ShareLinksStore');
    const ShareLinksHttp = require('../server/core/ShareLinksHttp');
    const profileGenreFilter = require('../shared/ProfileGenreFilter');

    await temporary(async dir => {
        const bookDir = path.join(dir, 'books');
        await fs.ensureDir(bookDir);
        const rawPayload = Buffer.from('<FictionBook><body><section><p>' + 'Тестовый текст для докачки. '.repeat(20) + '</p></section></body></FictionBook>', 'utf8');
        const cacheName = 'deadbeef01234567';
        await fs.writeFile(path.join(bookDir, cacheName), zlib.gzipSync(rawPayload));
        await fs.writeFile(path.join(bookDir, `${cacheName}.raw`), rawPayload);
        await fs.writeJson(path.join(bookDir, `${cacheName}.d.json`), {
            downFileName: 'cosmos.fb2',
            size: rawPayload.length,
        });

        const readingListStore = new ReadingListStore({dataDir: dir, adminPassword: 'fixture-admin-password'});
        const alice = await readingListStore.createUser({
            name: 'Алиса', login: 'alice', passwordHash: 'fixture-hash',
        });
        const admin = (await readingListStore.load()).users.find(user => user.isAdmin);
        assert(admin, 'Admin user must exist');

        const shareStore = new ShareLinksStore(dir);
        const bookRow = {
            _uid: 'uid-sf-1',
            title: 'Космический роман',
            author: 'Иван Авторов',
            genre: 'sf',
            ext: 'fb2',
            size: rawPayload.length,
            lang: 'ru',
            del: 0,
        };
        const webWorker = {
            readingListStore,
            getShareLinksStore: () => shareStore,
            getBookRecordByUid: async(uid) => (uid === bookRow._uid ? {...bookRow} : null),
            getBookLink: async(uid, restriction) => {
                if (uid !== bookRow._uid) throw new Error('Not found');
                if (!profileGenreFilter.allowsBook(restriction, bookRow)) {
                    throw new Error(profileGenreFilter.RESTRICTED_BOOK_ERROR);
                }
                return {link: `/book/${cacheName}`};
            },
            applyMetadataOverridesToSearchResult: async(res) => res,
        };

        const app = express();
        const security = {
            clientIp: (req) => String(req.headers['x-test-client-ip'] || '127.0.0.1'),
        };
        ShareLinksHttp.register(
            app,
            {rootPathStatic: '/reader', bookDir},
            webWorker,
            () => 'application/x-fictionbook+xml',
            security,
        );

        const server = http.createServer(app);
        await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
        const baseUrl = `http://127.0.0.1:${server.address().port}`;
        try {
            // 1. P1 regression: valid link must return 200 and reflect owner genreFilter updates immediately
            const link = await shareStore.create({
                ownerId: alice.id, kind: 'book', targetId: bookRow._uid, title: bookRow.title,
                ttlHours: 24, maxDownloads: 0, prefix: '/reader',
            });
            const okLanding = await fetch(`${baseUrl}${link.url}`);
            assert.strictEqual(okLanding.status, 200);
            assert((await okLanding.text()).includes('Космический роман'));

            await readingListStore.setUserGenreFilter(admin.id, alice.id, {
                mode: 'allow', genres: ['children'],
            });
            const blockedLanding = await fetch(`${baseUrl}${link.url}`);
            assert.strictEqual(blockedLanding.status, 404);
            const blockedDownload = await fetch(`${baseUrl}${link.url}/download`, {
                headers: {'accept-encoding': 'identity'},
            });
            assert.strictEqual(blockedDownload.status, 404);

            await readingListStore.setUserGenreFilter(admin.id, alice.id, {
                mode: 'none', genres: [],
            });
            const restoredLanding = await fetch(`${baseUrl}${link.url}`);
            assert.strictEqual(restoredLanding.status, 200);

            // 2. P1 regression: first non-zero Range request must STILL consume quota (no bypass)
            const bypassLink = await shareStore.create({
                ownerId: alice.id, kind: 'book', targetId: bookRow._uid, title: bookRow.title,
                ttlHours: 24, maxDownloads: 1, prefix: '/reader',
            });
            const partialFirst = await fetch(`${baseUrl}${bypassLink.url}/download`, {
                headers: {'accept-encoding': 'identity', range: 'bytes=1-20', 'x-test-client-ip': '10.0.0.1'},
            });
            assert.strictEqual(partialFirst.status, 206);
            await partialFirst.arrayBuffer();
            const afterPartialFull = await fetch(`${baseUrl}${bypassLink.url}/download`, {
                headers: {'accept-encoding': 'identity', 'x-test-client-ip': '10.0.0.1'},
            });
            assert.strictEqual(afterPartialFull.status, 410);

            // 3. P1 regression: legitimate Range resume after last quota slot succeeds for same client, fails for others/new GET
            const resumeLink = await shareStore.create({
                ownerId: alice.id, kind: 'book', targetId: bookRow._uid, title: bookRow.title,
                ttlHours: 24, maxDownloads: 1, prefix: '/reader',
            });
            const chunk1 = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {'accept-encoding': 'identity', range: 'bytes=0-31', 'x-test-client-ip': '10.0.0.2'},
            });
            assert.strictEqual(chunk1.status, 206);
            const chunk1Etag = chunk1.headers.get('etag');
            assert(chunk1Etag && chunk1Etag.startsWith('"'), 'Share download must expose a strong ETag');
            assert.strictEqual((await chunk1.arrayBuffer()).byteLength, 32);

            const chunk2SameIp = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {
                    'accept-encoding': 'identity',
                    range: 'bytes=32-63',
                    'if-range': chunk1Etag,
                    'x-test-client-ip': '10.0.0.2',
                },
            });
            assert.strictEqual(chunk2SameIp.status, 206);
            assert.strictEqual((await chunk2SameIp.arrayBuffer()).byteLength, 32);

            // Malformed/multi-range/weak If-Range must NEVER slip through as 200 OK without quota
            const invertedRange = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {'accept-encoding': 'identity', range: 'bytes=32-10', 'x-test-client-ip': '10.0.0.2'},
            });
            assert.strictEqual(invertedRange.status, 410);

            const multiRange = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {'accept-encoding': 'identity', range: 'bytes=32-40, 0-10', 'x-test-client-ip': '10.0.0.2'},
            });
            assert.strictEqual(multiRange.status, 410);

            const weakIfRange = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {
                    'accept-encoding': 'identity',
                    range: 'bytes=32-63',
                    'if-range': `W/${chunk1Etag}`,
                    'x-test-client-ip': '10.0.0.2',
                },
            });
            assert.strictEqual(weakIfRange.status, 410);

            const staleIfRange = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {
                    'accept-encoding': 'identity',
                    range: 'bytes=32-63',
                    'if-range': '"stale-etag"',
                    'x-test-client-ip': '10.0.0.2',
                },
            });
            assert.strictEqual(staleIfRange.status, 410);

            // RFC 9110 §13.1.5: HTTP-date If-Range must match Last-Modified exactly (later/earlier dates fail)
            const lastModified = chunk1.headers.get('last-modified');
            assert(lastModified, 'Share download must expose Last-Modified');
            const exactDateResume = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {
                    'accept-encoding': 'identity',
                    range: 'bytes=32-63',
                    'if-range': lastModified,
                    'x-test-client-ip': '10.0.0.2',
                },
            });
            assert.strictEqual(exactDateResume.status, 206);
            await exactDateResume.arrayBuffer();

            const laterDate = new Date(Date.parse(lastModified) + 60000).toUTCString();
            const laterDateIfRange = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {
                    'accept-encoding': 'identity',
                    range: 'bytes=32-63',
                    'if-range': laterDate,
                    'x-test-client-ip': '10.0.0.2',
                },
            });
            assert.strictEqual(laterDateIfRange.status, 410);

            const earlierDate = new Date(Date.parse(lastModified) - 60000).toUTCString();
            const earlierDateIfRange = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {
                    'accept-encoding': 'identity',
                    range: 'bytes=32-63',
                    'if-range': earlierDate,
                    'x-test-client-ip': '10.0.0.2',
                },
            });
            assert.strictEqual(earlierDateIfRange.status, 410);

            const chunk2OtherIp = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {'accept-encoding': 'identity', range: 'bytes=32-63', 'x-test-client-ip': '10.0.0.99'},
            });
            assert.strictEqual(chunk2OtherIp.status, 410);

            const freshGetSameIp = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {'accept-encoding': 'identity', 'x-test-client-ip': '10.0.0.2'},
            });
            assert.strictEqual(freshGetSameIp.status, 410);

            // File version change invalidates resume grant (cannot resume new file version under old quota)
            const updatedRaw = Buffer.concat([rawPayload, Buffer.from('<!-- v2 -->', 'utf8')]);
            await fs.writeFile(path.join(bookDir, `${cacheName}.raw`), updatedRaw);
            await fs.writeJson(path.join(bookDir, `${cacheName}.d.json`), {
                downFileName: 'cosmos.fb2',
                size: updatedRaw.length,
            });
            const changedFileResume = await fetch(`${baseUrl}${resumeLink.url}/download`, {
                headers: {'accept-encoding': 'identity', range: 'bytes=32-63', 'x-test-client-ip': '10.0.0.2'},
            });
            assert.strictEqual(changedFileResume.status, 410);
        } finally {
            await new Promise(resolve => server.close(resolve));
        }
    });
}

async function testShareLinksStoreLifecycle() {
    const ShareLinksStore = require('../server/core/ShareLinksStore');
    await temporary(async dir => {
        const store = new ShareLinksStore(dir);
        const link = await store.create({
            ownerId: 'u1', kind: 'book', targetId: 'book-uid-1', title: 'Дюна',
            ttlHours: 24, maxDownloads: 2, prefix: '/reader',
        });
        assert.strictEqual(link.kind, 'book');
        assert.strictEqual(link.url, `/reader/s/${link.token}`);
        assert(await store.resolve(link.token));
        assert.strictEqual(await store.resolve('wrong-token-12345678901234567890'), null);

        const listOwner = await store.list('u1', false, false, '/reader');
        assert.strictEqual(listOwner.length, 1);
        const listOther = await store.list('u2', false, false, '/reader');
        assert.strictEqual(listOther.length, 0);
        const listAdminAll = await store.list('admin', true, true, '/reader');
        assert.strictEqual(listAdminAll.length, 1);

        assert.strictEqual((await store.consumeDownload(link.token)).status, 'allowed');
        assert.strictEqual((await store.consumeDownload(link.token)).status, 'allowed');
        assert.strictEqual((await store.consumeDownload(link.token)).status, 'limit_reached');

        assert.strictEqual(await store.revoke('u2', false, link.id), false);
        assert.strictEqual(await store.revoke('u1', false, link.id), true);
        assert.strictEqual(await store.resolve(link.token), null);

        const controller = require('../server/controllers/WebSocketController').prototype;
        assert.strictEqual(controller.isCsrfProtectedAction('create-share-link'), true);
        assert.strictEqual(controller.isCsrfProtectedAction('revoke-share-link'), true);
    });
}

module.exports = [testReadingAndAudioRevisionConflicts, testSeriesProgressAndShelfFlags, testUnavailableShelfProgress, testTitleWordMatchesSurviveListFilters, testReaderBookReplacement, testFolderIncrementalSearchAndSmartShelves, testBatchDownloadScopeAndArchive, testFolderBootAndFailedRefreshKeepsIndex, testFolderEpubAndConcurrentChanges, testImportWriteBudget, testOverviewPinnedShelvesAreOrderedBoundedAndPrivate, testCatalogRandomBookRespectsFiltersUnreadAndExclusions, testShareLinksStoreLifecycle, testShareLinksHttpGenreFilterAndRangeQuota];
if (require.main === module) {
    require('../server/core/Logger');
    (async() => {
        await new (require('../server/core/AppLogger'))().init({loggingEnabled: false, name: 'library-improvements-tests'});
        for (const test of module.exports) { await test(); console.log(`ok ${test.name}`); }
    })()
        .catch(error => { console.error(error); process.exitCode = 1; });
}
