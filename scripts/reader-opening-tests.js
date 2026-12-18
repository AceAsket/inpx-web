const assert = require('assert');
const fs = require('fs-extra');
const os = require('os');
const path = require('path');
const Fb2Helper = require('../server/core/fb2/Fb2Helper');

async function testReaderColdDocumentDoesNotWaitForReviewIndex() {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-reader-opening-'));
    let releaseReviews;
    let normalInfo;
    let timeout;
    const reviewGate = new Promise(resolve => { releaseReviews = resolve; });
    try {
        const record = {id: 1, _uid: 'cold-book', ext: 'fb2', title: 'Первое открытие', author: 'Автор'};
        const xml = '<FictionBook><description><title-info><book-title>Первое открытие</book-title><lang>ru</lang></title-info></description>' +
            '<body><section><p>Текст книги доступен без отзывов.</p></section></body></FictionBook>';
        await fs.writeFile(path.join(dir, 'cold'), xml);
        const worker = Object.create(require('../server/core/WebWorker').prototype);
        worker.config = {bookDir: dir, bookPathStatic: '/book', branch: 'production'};
        worker.checkMyState = () => {};
        worker.fb2Helper = new Fb2Helper();
        worker.db = {esc: JSON.stringify, select: async() => [record]};
        worker.getBookLink = async() => ({link: '/book/cold', size: Buffer.byteLength(xml)});
        worker.readingListStore = {getMetadataOverrides: async() => ({})};
        let reviewCalls = 0;
        let indexingStarted;
        const indexing = new Promise(resolve => { indexingStarted = resolve; });
        worker.getReviewArchiveState = async() => ({signature: 'reviews-v1'});
        worker.getBookReviews = async() => {
            reviewCalls++;
            indexingStarted();
            await reviewGate;
            return [{text: 'Отзыв из библиотеки'}];
        };
        worker.getBookLibraryRating = async() => { await reviewGate; return {rating: 5}; };
        normalInfo = worker.getBookInfo(record._uid);
        await indexing;
        const reader = await Promise.race([
            worker.getBookInfo(record._uid, {readerOnly: true}),
            new Promise((resolve, reject) => {
                timeout = setTimeout(() => reject(new Error('Reader waited for review indexing')), 1500);
            }),
        ]);
        clearTimeout(timeout);
        assert.strictEqual(reader.bookInfo.book.title, record.title);
        assert.ok(JSON.stringify(reader.bookInfo.fb2).includes('Текст книги доступен без отзывов.'));
        assert.deepStrictEqual(reader.bookInfo.reviews, []);
        assert.strictEqual((await fs.readJson(path.join(dir, 'cold.i.json'))).reviewSignature, undefined);
        releaseReviews();
        const full = await normalInfo;
        assert.deepStrictEqual(full.bookInfo.reviews, [{text: 'Отзыв из библиотеки'}]);
        assert.deepStrictEqual(full.bookInfo.libraryRating, {rating: 5});
        assert.strictEqual(full.bookInfo.reviewSignature, 'reviews-v1');
        worker.getReviewArchiveState = async() => { throw new Error('Reader accessed review archives'); };
        assert.deepStrictEqual((await worker.getBookInfo(record._uid, {readerOnly: true})).bookInfo.fb2, reader.bookInfo.fb2);
        worker.getReviewArchiveState = async() => ({signature: 'reviews-v1'});
        await worker.getBookInfo(record._uid);
        assert.strictEqual(reviewCalls, 1, 'Full book info must retain its review cache');
        // A cache created by reading must still receive reviews on a later Info request.
        await fs.remove(path.join(dir, 'cold.i.json'));
        await worker.getBookInfo(record._uid, {readerOnly: true});
        const laterInfo = await worker.getBookInfo(record._uid);
        assert.deepStrictEqual(laterInfo.bookInfo.reviews, full.bookInfo.reviews);
        assert.strictEqual(reviewCalls, 2);
    } finally {
        clearTimeout(timeout);
        releaseReviews();
        if (normalInfo) await normalInfo.catch(() => {});
        await fs.remove(dir);
    }
}

async function testCatalogOpensReaderBeforeColdFilePreparation() {
    const source = await fs.readFile(path.resolve(__dirname, '../client/components/Search/BaseList.js'), 'utf8');
    const method = source.slice(source.indexOf('    async download(book, action, format = '), source.indexOf('    getBookUid(book = {}'));
    const pendingPreparation = new Promise(() => {});
    const BaseList = new Function('utils', 'axios', 'window', 'bookFormats', `return class {${method}}`)(
        {sleep: () => pendingPreparation}, {}, {location: {origin: 'http://localhost'}}, require('../shared/BookFormats'));
    const list = new BaseList();
    list.config = {onlineReaderEnabled: true};
    const events = [];
    list.$router = {push: async route => { events.push(route); }};
    list.api = {getBookLink: async() => { throw new Error('Reader must prepare its own file'); }};
    list.$root = {stdDialog: {alert: message => { throw new Error(message); }}};
    list.getErrorMessage = async error => error.message;
    await list.download({_uid: 'cold-book', ext: 'FB2'}, 'readBook');
    assert.deepStrictEqual(events, [{path: '/reader', query: {bookUid: 'cold-book'}}]);
    assert.strictEqual(list.downloadFlag, false);
    assert.strictEqual(list.loadingMessage2, '');
    await list.download({_uid: 'epub-book', ext: 'epub'}, 'readBook');
    assert.deepStrictEqual(events.pop(), {path: '/reader', query: {bookUid: 'epub-book'}});
    // External readers still need a prepared URL.
    list.config.onlineReaderEnabled = false;
    list.list = {liberamaReady: true};
    list.api.getBookLink = async() => ({link: '/book/prepared'});
    list.$emit = (name, event) => { events.push({name, event}); };
    await list.download({_uid: 'external-book', ext: 'fb2'}, 'readBook');
    assert.deepStrictEqual(events[1], {name: 'listEvent', event: {action: 'submitUrl', data: 'http://localhost/book/prepared'}});
}

async function testBookCardSkipsIllustrationsAndPreparesBookInBackground() {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-book-card-'));
    try {
        const record = {id: 7, _uid: 'card-book', ext: 'fb2', file: '12345', folder: 'f.fb2-12000-12999.7z', title: 'Карточка'};
        const xml = '<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><book-title>Карточка</book-title>' +
            '<annotation><p>Аннотация книги.</p></annotation><coverpage><image l:href="#cover"/></coverpage></title-info></description>' +
            '<body><section><title><p>Глава 1</p></title><p>Текст <image l:href="#1"/> и <image l:href="#2"/></p>' +
            Array.from({length: 25}, (_, num) => `<image l:href="#${num + 3}"/>`).join('') + '<image l:href="#1"/></section></body></FictionBook>';
        const worker = Object.create(require('../server/core/WebWorker').prototype);
        worker.config = {bookDir: dir};
        worker.checkMyState = () => {};
        worker.fb2Helper = new Fb2Helper();
        worker.db = {esc: JSON.stringify, select: async() => [record]};
        worker.readingListStore = {getMetadataOverrides: async() => ({})};
        worker.applyPreparedBookSizesToRows = async() => {};
        worker.dbConfig = async() => ({inpxHash: 'card-index-v1'});
        worker.getReviewArchiveState = async() => ({signature: 'reviews-v1'});
        worker.getBookReviews = async() => [{text: 'Отзыв'}];
        worker.getBookLibraryRating = async() => null;
        worker.injectFblibraryImages = async() => { throw new Error('Card must not extract illustrations'); };
        let extractions = 0;
        worker.extractBook = async() => {
            extractions++;
            const file = path.join(dir, `extracted-${extractions}`);
            await fs.writeFile(file, xml);
            return file;
        };
        let prepared;
        const preparedOnce = new Promise(resolve => { prepared = resolve; });
        let preparations = 0;
        worker.prepareBookLink = async(bookUid) => {
            preparations++;
            await new Promise(resolve => setTimeout(resolve, 20));
            prepared(bookUid);
            return {link: '/book/hash', size: 1};
        };

        const {bookInfo} = await worker.getBookCardInfo(record._uid);
        assert.strictEqual(bookInfo.book.title, 'Карточка');
        assert.strictEqual(bookInfo.cover, '');
        assert.deepStrictEqual(bookInfo.reviews, [{text: 'Отзыв'}]);
        assert.deepStrictEqual(bookInfo.contents.map(item => item.title), ['Глава 1']);
        assert.strictEqual(bookInfo.annotationMeta.stats.images, 27, 'Different illustrations referenced in the text');
        assert.strictEqual(bookInfo.galleryCount, 18);
        const fb2 = JSON.stringify(bookInfo.fb2);
        assert.ok(fb2.includes('Аннотация книги.'));
        assert.ok(!fb2.includes('Текст'), 'The card sends only <description>');
        assert.strictEqual(await preparedOnce, record._uid, 'The full book is prepared in the background');

        // Reading and downloading during the background preparation wait for the same work.
        await Promise.all(worker.bookLinkJobs.values());
        const [first, second] = await Promise.all([worker.getBookLink(record._uid), worker.getBookLink(record._uid)]);
        assert.strictEqual(preparations, 2, 'Two parallel requests prepare the book once');
        assert.notStrictEqual(first, second);
        assert.deepStrictEqual(first, second);

        worker.getReviewArchiveState = async() => { throw new Error('Broken review archive'); };
        const cached = (await worker.getBookCardInfo(record._uid)).bookInfo;
        assert.strictEqual(extractions, 1, 'The second card opening uses the card cache');
        assert.strictEqual(cached.book.title, 'Карточка', 'A review failure does not block the card');
        assert.deepStrictEqual(cached.reviews, [{text: 'Отзыв'}]);
        assert.ok(!(await fs.readdir(dir)).some(name => name.startsWith('extracted-')), 'Extracted FB2 files are removed');
    } finally {
        await fs.remove(dir);
    }
}

async function testBackgroundLibraryWorkWaitsForUser() {
    const worker = Object.create(require('../server/core/WebWorker').prototype);
    const events = [];
    let finishCard;
    const card = worker.runForeground(() => new Promise(resolve => { finishCard = resolve; }));

    const covers = [1, 2, 3].map(n => worker.runBackground(async() => { events.push(`cover ${n}`); }));
    const cancelled = worker.runBackground(async() => { events.push('closed cover'); }, () => true);
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.deepStrictEqual(events, [], 'Covers wait while the user waits for the card');

    finishCard();
    await card;
    await Promise.all([...covers, cancelled]);
    assert.deepStrictEqual(events, ['cover 1', 'cover 2', 'cover 3'], 'Covers run after the card, a closed request is skipped');

    // Background reads use the profile limit and the shared background mark;
    // the book preparation inside them does not stop other background work.
    const resourceRuntime = require('../server/core/ResourceRuntime');
    let active = 0, maxActive = 0;
    const requests = 5;
    await Promise.all(Array.from({length: requests}, () => worker.runBackground(async() => {
        assert.ok(resourceRuntime.isBackground());
        await worker.runForeground(async() => {});
        maxActive = Math.max(maxActive, ++active);
        await new Promise(resolve => setTimeout(resolve, 5));
        active--;
    })));
    assert.strictEqual(maxActive, Math.min(requests, resourceRuntime.settings.limits.background));
    assert.strictEqual(worker.foregroundJobs, 0);
}

async function testBookGalleryReturnsFirstImagesWithoutCover() {
    const dir=await fs.mkdtemp(path.join(os.tmpdir(),'inpx-gallery-opening-'));
    try {
        const image=Buffer.from('89504e470d0a1a0a','hex').toString('base64');
        const xml='<FictionBook xmlns:l="x"><description><title-info><coverpage><image l:href="#cover"/></coverpage></title-info></description>' +
            `<binary id="cover" content-type="image/png">${image}</binary>` +
            Array.from({length:20},(_,num)=>`<binary id="${num}" content-type="image/png">${image}</binary>`).join('')+'</FictionBook>';
        const worker=Object.create(require('../server/core/WebWorker').prototype);
        worker.config={bookDir:dir,tempDir:dir};worker.fb2Helper=new Fb2Helper();worker.checkMyState=()=>{};
        worker.db={esc:JSON.stringify,select:async()=>[{_uid:'gallery-book',ext:'fb2',file:'123',folder:'book.7z'}]};
        worker.dbConfig=async()=>({inpxHash:'fixture'});worker.scheduleCacheClean=()=>{};
        worker.getBookInfo=async()=>assert.fail('Gallery must not prepare the full reader document');
        worker.extractBook=async()=>{const file=path.join(dir,'extracted');await fs.writeFile(file,xml);return file;};
        const {images,limited}=await worker.getBookGallery('gallery-book');
        assert.deepStrictEqual(images.map(image=>image.id),Array.from({length:18},(_,num)=>String(num)));
        assert.strictEqual(images[0].contentType,'image/png');assert.strictEqual(images[1].data,image);
        assert.strictEqual(limited,true);
    } finally {await fs.remove(dir);}
}

async function testInactiveReaderSkipsCardRoutesAndDiscardsLateDocuments() {
    const source = await fs.readFile(path.resolve(__dirname, '../client/components/Reader/Reader.vue'), 'utf8');
    const key = source.slice(source.indexOf('    get readerSourceKey() {'), source.indexOf('    get readerHeaderTitle() {'));
    const load = source.slice(source.indexOf('    cancelReaderLoad() {'), source.indexOf('    restoreProgress() {'));
    const orientation = source.slice(source.indexOf('    clearPagedOrientation() {'), source.indexOf('    schedulePagedViewportBuild() {'));
    const Reader = new Function(`return class {pagedOrientationTimer = null; ${key}${load}${orientation}}`)();
    const reader = new Reader();
    Object.assign(reader, {readerActive: true, isStandaloneMode: false, bookUid: 'same-uid', $route: {path: '/book'}, currentUserId: 'test', config: {profileAuthorized: true}});
    assert.strictEqual(reader.readerSourceKey, '', 'A book-details UID must not activate the cached reader');
    await reader.loadReader(); // No API or layout dependencies may be touched.
    reader.$route.path = '/reader';
    reader.readerSessionKey = 'alice';
    const alice = reader.readerSourceKey;
    assert.strictEqual(alice, 'book:same-uid:alice');
    reader.readerSessionKey = 'bob';
    assert.notEqual(reader.readerSourceKey, alice, 'The same book in another profile needs fresh state');
    reader.readerActive = false;
    assert.strictEqual(reader.readerSourceKey, '');
    reader.readerActive = true; reader.isStandaloneMode = true; reader.$route.path = '/reader-lab';
    reader.standaloneSource = {sourceKey: 'sample'};
    assert.strictEqual(reader.readerSourceKey, 'standalone:sample', 'The standalone reader retains its own lifecycle');

    let finish, started;
    const gate = new Promise(resolve => {finish = resolve;});
    const requested = new Promise(resolve => {started = resolve;});
    let parsed = 0, bookSignal, stateSignal;
    Object.assign(reader, {isStandaloneMode: false, $route: {path: '/reader'}, readerLoadJobId: 0, pagedBuildJobId: 0, $refs: {},
        pagedLayoutCache: new Map([['old-document', {type: 'partial'}]]), bottomClipCompensationByGeometry: new Map(), bottomClipCalibrationAttemptsByGeometry: new Map(),
        readerPageFootnotes: new Map([['old-note', 'Note from the previous book']]),
        resetBottomClipCalibrationSample() {}, cancelCompactChromeBuildPendingClear() {}, clearCompactChromeStatusHold() {},
        afterLayoutRefreshPaint: async() => {}, applyStoredReaderPreferences: async() => {}, uiText: {}, applyReaderDocumentSource: async() => {parsed++;},
        $root: {api: {
            getReaderBook: async(uid, {signal}) => {assert.strictEqual(uid, 'same-uid'); bookSignal = signal; started(); return gate;},
            getReaderState: async(uid, {signal}) => {stateSignal = signal; return {};},
        }},
    });
    const pending = reader.loadReader();
    await requested;
    assert.strictEqual(reader.pagedLayoutCache.size, 0, 'A new document clears pagination checkpoints before fetching its text');
    assert.strictEqual(reader.readerPageFootnotes.size, 0, 'A new document clears footnotes from the previous book');
    assert.strictEqual(bookSignal, stateSignal);
    assert.strictEqual(bookSignal.aborted, false);
    reader.readerActive = false; reader.cancelReaderLoad();
    assert.strictEqual(bookSignal.aborted, true, 'Leaving the reader aborts the book request');
    finish({bookInfo: {book: {}, fb2: 'obsolete large document'}});
    await pending;
    assert.strictEqual(parsed, 0, 'Leaving the reader discards late responses before parsing or pagination');
    assert.strictEqual(reader.loading, false);
}

async function testReaderReflowPrefersTheMostSpecificTextMatch() {
    const source = await fs.readFile(path.join(__dirname, '../client/components/Reader/Reader.vue'), 'utf8');
    const method = source.slice(source.indexOf('    findPagedPageIndexByTextSnippet('), source.indexOf('    findPagedPageIndexByReaderTextAnchor('));
    const Reader = new Function(`return class {${method}}`)();
    const reader = new Reader();
    const position = 'После длинной паузы собеседник повторил свой вопрос и развернул старую карту.';
    reader.pagedPages = [
        {html: 'После длинной паузы собеседник встал и вышел из комнаты.'},
        {html: 'Он посмотрел в окно.'},
        {html: position},
    ];
    reader.normalizeReaderSearchText = value => value.trim();
    reader.getHtmlReaderSearchText = value => value.toLowerCase();
    assert.strictEqual(reader.findPagedPageIndexByTextSnippet(position, 0), 2, 'A short repeated phrase must not send the reader to an earlier scene');
}

async function testDeferredDocumentSearchText() {
    const source = await fs.readFile(path.join(__dirname, '../client/components/Reader/readerTextUtils.js'));
    const {createDocumentSearchText, normalizeReaderSearchText} = await import('data:text/javascript;base64,' + source.toString('base64'));
    const pending = new Map();
    let id = 0;
    const enqueue = fn => { pending.set(++id, fn); return id; };
    const remove = key => pending.delete(key);
    const host = {requestAnimationFrame:enqueue, cancelAnimationFrame:remove, requestIdleCallback:enqueue,
        cancelIdleCallback:remove, setTimeout:enqueue, clearTimeout:remove};
    const tick = () => {
        assert.strictEqual(pending.size, 1);
        const [key, fn] = pending.entries().next().value;
        pending.delete(key);
        fn();
    };
    const raw = '  АбВ\t'.repeat(32000) + 'ΟΣ😀'.repeat(66000) + '\n\u00a0  İ Ёж  ' + ' '.repeat(140000) + 'конец';
    const expected = normalizeReaderSearchText(raw).toLowerCase();
    for (const ticks of [0, 1, 2, 3, 10]) {
        const index = createDocumentSearchText('', host);
        index.usePlainText({textContent:raw});
        index.schedule();
        index.schedule();
        for (let i = 0; i < ticks && pending.size; i++) tick();
        assert.strictEqual(index.get(), expected);
        index.schedule();
        assert.strictEqual(index.get(), expected);
        assert.strictEqual(pending.size, 0);
    }
    delete host.requestIdleCallback;
    const old = createDocumentSearchText('', host);
    old.usePlainText({textContent:raw});
    old.schedule();
    tick(); tick(); tick();
    assert.strictEqual(pending.size, 1);
    old.stop();
    assert.strictEqual(pending.size, 0);
    const current = createDocumentSearchText('  Позиция   в книге  ', host);
    current.schedule();
    tick(); tick(); tick();
    assert.strictEqual(current.get(), 'позиция в книге');
    assert.strictEqual(createDocumentSearchText('', host).get(), '');
}

module.exports = [testDeferredDocumentSearchText, testReaderColdDocumentDoesNotWaitForReviewIndex, testCatalogOpensReaderBeforeColdFilePreparation,
    testInactiveReaderSkipsCardRoutesAndDiscardsLateDocuments,
    testBookCardSkipsIllustrationsAndPreparesBookInBackground, testBackgroundLibraryWorkWaitsForUser,
    testBookGalleryReturnsFirstImagesWithoutCover, testReaderReflowPrefersTheMostSpecificTextMatch];
