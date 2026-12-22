const assert = require('assert');
const {EventEmitter} = require('node:events');
const he = require('he');
const express = require('express');
const XmlParser = require('../server/core/xml/XmlParser');

function readXml(text) {
    const xml = new XmlParser(); xml.fromString(text);
    return xml;
}

function anchors(html) {
    return [...html.matchAll(/<a\b[^>]*href="([^"]*)"[^>]*>([\s\S]*?)<\/a>/g)]
        .map(match => ({href:he.decode(match[1]), label:he.decode(match[2])}));
}

function fixture(options = {}) {
    const BookPage = require('../server/core/opds/BookPage');
    const AuthorPage = require('../server/core/opds/AuthorPage');
    const SeriesPage = require('../server/core/opds/SeriesPage');
    const root = '/library/opds';
    const book = {_uid:'one', title:'Первая книга', author:'Стругацкий Аркадий,Стругацкий Борис', series:'Мир & «Полдень»', serno:2,
        genre:'sf', lang:'ru', ext:'epub', file:'one', folder:'books.zip', size:1234, date:'2026-10-26', del:0, insno:0, libid:1, ...options.book};
    const books = [book, {...book, _uid:'two', title:'Следующая книга', serno:3}];
    const calls = {info:0, authors:[], series:[]};
    const config = {opdsRoot:root, opds:{root}, bookPathStatic:'/library/book', rootPathStatic:'/library'};
    const worker = {
        remoteLib:options.remote || null,
        getGenreMap:async() => new Map([['sf','Фантастика']]),
        getGenreTree:async() => ({genreTree:[]}),
        getBookRecordByUid:async uid => books.find(item => item._uid === uid),
        getBookPreview:async() => ({bookPreview:{annotation:'Первая строка & продолжение.\n\nТекст <примера>.',publishedYear:'2013'}}),
        applyMetadataOverridesToSearchResult:async() => {},
        getBookCardInfo:async(uid,settings) => {assert.deepStrictEqual(settings,{lazyExtras:!options.remote},'Local OPDS skips reviews; remote OPDS retains its existing metadata path'); calls.info++; return {bookInfo:{book:books.find(item => item._uid === uid), fb2:options.fb2 || false}};},
        getAuthorBookList:async(id, name) => {calls.authors.push(name); return {books:books.filter(item => item.author.split(',').includes(name))};},
        getSeriesBookList:async name => {calls.series.push(name); return {books:books.filter(item => item.series === name)};},
    };
    const pages = new Map([['book', BookPage], ['author', AuthorPage], ['series', SeriesPage]].map(([name, Type]) => {
        const page = Object.create(Type.prototype);
        Object.assign(page, {config, webWorker:worker, opdsRoot:root, id:name, title:name, rootTag:'feed'});
        return [name, page];
    }));
    pages.set('book/entry', Object.assign(Object.create(pages.get('book')), {rootTag:'entry'}));
    const request = (name, query) => ({query, originalUrl:`${root}/${name}?${new URLSearchParams(query)}`});
    const detail = async(query = {}) => {
        const source = await pages.get('book').body(request('book', {uid:book._uid, ...query}));
        const xml = readXml(source), entry = xml.$$('feed/entry/');
        const html = he.decode(entry.text('content') || '');
        const allLinks = anchors(html);
        return {source, xml, entry, html, links:allLinks.filter(link => /\/(author|series)\?/.test(link.href)), extras:allLinks.filter(link => /\/book\/(reviews|authors)\?/.test(link.href))};
    };
    return {root, book, books, calls, pages, request, detail};
}

async function testOpdsBookDescriptionLinksAndAuthorUris() {
    const value = fixture(), user = 'profile & один';
    const result = await value.detail({user});
    assert.deepStrictEqual(result.extras.map(link => link.label), ['Отзывы', 'Об авторах']);
    for (const link of result.extras) {
        const url = new URL(link.href, 'http://example.test');
        assert.strictEqual(url.searchParams.get('user'), user);
        assert.strictEqual(url.searchParams.get('uid'), value.book._uid);
    }
    assert.strictEqual(value.calls.info, 0, 'EPUB description uses the bounded preview without preparing the full card');
    assert.equal(result.entry.text('dc:issued'), '2013');
    assert.ok(result.html.startsWith('<p>Год: 2013</p>'));
    assert.ok(result.html.includes('<p>Первая строка &amp; продолжение.</p><p>Текст &lt;примера&gt;.</p>'));
    assert.strictEqual(result.entry.attrs('content').type, 'html');
    assert.deepStrictEqual(result.links.map(link => link.label), ['Стругацкий Аркадий', 'Стругацкий Борис', 'Мир & «Полдень» #2']);
    for (const link of result.links) {
        const url = new URL(link.href, 'http://example.test');
        assert.strictEqual(url.searchParams.get('user'), user);
        const key = url.pathname.endsWith('/author') ? 'author' : 'series';
        const expected = key === 'author' ? link.label : value.book.series;
        assert.strictEqual(url.pathname, `${value.root}/${key}`);
        assert.strictEqual(url.searchParams.get(key), '=' + expected);
        assert.strictEqual(url.searchParams.size, 2);
    }
    const authors = result.entry.$$array('author');
    assert.strictEqual(authors.length, 2);
    for (let i = 0; i < authors.length; i++) {
        assert.strictEqual(he.decode(authors[i].text('/name')), result.links[i].label);
        assert.strictEqual(he.decode(authors[i].text('/uri')), result.links[i].href);
    }
    const collections = result.entry.$$array('link').map(link => link.attrs()).filter(link => link.rel === 'collection');
    assert.strictEqual(collections.length, 3);
    assert.deepStrictEqual(collections.map(link => he.decode(link.href)), result.links.map(link => link.href));
    assert.ok(collections.every(link => link.type.includes('profile=opds-catalog')));
    const related = result.entry.$$array('link').map(link => link.attrs()).filter(link => link.rel === 'related' && /\/(author|series)\?/.test(he.decode(link.href)));
    assert.deepStrictEqual(related, collections.map(link => ({...link, rel:'related'})), 'Related links cover every coauthor and series without changing acquisitions');
    assert.ok(result.source.includes('rel="http://opds-spec.org/acquisition"'));
    assert.ok(!result.links.some(link => link.href.includes('/#/')), 'Description links must open OPDS, not the web app');
}

async function testOpdsBookNavigationPreservesProfileAcrossFeeds() {
    const value = fixture();
    const app = express();
    for (const [name, page] of value.pages)
        app.get(`${value.root}/${name}`, async(req, res, next) => {
            try { res.type('application/atom+xml').send(await page.body(req)); } catch (error) { next(error); }
        });
    const server = await new Promise(resolve => {const instance = app.listen(0, '127.0.0.1', () => resolve(instance));});
    const base = `http://127.0.0.1:${server.address().port}`;
    const read = async href => {
        const url = new URL(href, base);
        assert.strictEqual(url.searchParams.get('user'), 'reader-one');
        const response = await fetch(url);
        assert.strictEqual(response.status, 200);
        assert.ok(response.headers.get('content-type').includes('application/atom+xml'));
        return readXml(await response.text());
    };
    try {
        const {links} = await value.detail({user:'reader-one'});
        const authorFeed = await read(links[0].href);
        assert.deepStrictEqual(value.calls.authors, ['Стругацкий Аркадий']);
        const bySeries = authorFeed.$$array('feed/entry').find(entry => entry.text('/title').startsWith('Книги по сериям'));
        const seriesList = await read(he.decode(bySeries.attrs('/link').href));
        const seriesFromAuthor = seriesList.$$array('feed/entry').map(entry => entry.attrs('/link')).find(link => link.rel === 'subsection');
        assert.ok(seriesFromAuthor);
        const authorSeriesFeed = await read(he.decode(seriesFromAuthor.href));
        const bookLinks = authorSeriesFeed.$$array('feed/entry').map(entry => entry.attrs('/link'));
        assert.strictEqual(bookLinks.length, 2);
        for (const link of bookLinks) await read(he.decode(link.href));
        const seriesFeed = await read(links.at(-1).href);
        assert.strictEqual(value.calls.series.at(-1), value.book.series);
        const entries = seriesFeed.$$array('feed/entry');
        assert.deepStrictEqual(entries.map(entry => he.decode(entry.text('/title'))), ['2. Первая книга (epub)', '3. Следующая книга (epub)']);
        for (const [index, entry] of entries.entries()) {
            await read(he.decode(entry.attrs('/link').href));
            const alternate = entry.$$array('/link').map(link => link.attrs()).find(link => link.rel === 'alternate');
            assert.strictEqual(alternate.type, 'application/atom+xml;type=entry;profile=opds-catalog');
            const full = await read(he.decode(alternate.href));
            assert.strictEqual(full.attrs('entry').xmlns, 'http://www.w3.org/2005/Atom');
            assert.strictEqual(full.text('entry/id'), entry.text('/id'));
            const html = he.decode(full.text('entry/content'));
            assert.ok(html.includes('Первая строка &amp; продолжение.'));
            const book = value.books[index];
            assert.ok(anchors(html).some(link => link.label === book.series + ' #' + book.serno));
        }
        const anonymous = await value.detail();
        assert.ok(anonymous.links.every(link => !new URL(link.href, base).searchParams.has('user')));
        const profiles = await Promise.all(['first', 'second'].map(user => value.detail({user})));
        profiles.forEach((result, i) => assert.ok(result.links.every(link => new URL(link.href, base).searchParams.get('user') === ['first','second'][i])));
    } finally {server.closeAllConnections(); await new Promise(resolve => server.close(resolve));}
}

async function testOpdsFb2AuthorsAndMultipleSeriesAreClickable() {
    const parser = readXml('<FictionBook><description><title-info><genre>sf</genre><author><last-name>Тестов</last-name><first-name>Автор</first-name></author>' +
        '<book-title>Книга</book-title><annotation><p>Аннотация <strong>жирная</strong><a href="javascript:bad()">ссылка</a></p></annotation>' +
        '<sequence name="Цикл &amp; первый" number="4"/><sequence name="Вторая серия" number="7"/><lang>ru</lang><date value="1989-12-01"/></title-info><publish-info><year>2018</year></publish-info></description></FictionBook>');
    for(const remote of [false,true]){
    const value = fixture({book:{ext:'fb2', author:'', series:'', serno:0}, fb2:parser.rawNodes,remote});
    const result = await value.detail({user:'reader'});
    assert.strictEqual(value.calls.info, 1);
    assert.deepStrictEqual(result.links.map(link => link.label), ['Тестов Автор', 'Цикл & первый #4', 'Вторая серия #7']);
    const firstSeries = new URL(result.links[1].href, 'http://example.test');
    assert.strictEqual(firstSeries.searchParams.get('series'), '=Цикл & первый', 'Decode FB2 XML entities before looking up catalogue names');
    assert.ok(result.html.includes('<b>жирная</b>'), 'Annotation formatting retained');
    assert.equal(result.entry.text('dc:issued'), '2018');
    assert.ok(!result.html.includes('javascript:'));
    assert.strictEqual(he.decode(result.entry.$$array('author')[0].text('/name')), 'Тестов Автор');
    const related = result.entry.$$array('link').map(link => link.attrs()).filter(link => link.rel === 'related' && /\/(author|series)\?/.test(he.decode(link.href)));
    assert.deepStrictEqual(new Set(related.map(link => he.decode(link.href))), new Set(result.links.map(link => link.href)));
    }
}

async function testOpdsFb2YearWithoutPublicationInfo() {
    for (const [date, expected] of [
        ['<date value="1989-12-01">Весна 1990</date>', '1989'],
        ['<date>2007</date>', '2007'],
        ['<date value="0000-00-00">нет данных</date>', ''],
    ]) {
        const parser = readXml('<FictionBook><description><title-info><book-title>Книга</book-title>' +
            date + '</title-info></description></FictionBook>');
        const value = fixture({book:{ext:'fb2'}, fb2:parser.rawNodes});
        const {entry, html} = await value.detail();
        assert.strictEqual(entry.text('dc:issued') || '', expected);
        assert.strictEqual(html.startsWith('<p>Год: '), Boolean(expected));
    }
}

async function testOpdsBookNavigationEscapesMetadataAndHandlesMissingValues() {
    const author = 'Автор & "A" <img src=x onerror=bad()>', series = 'Цикл #2? user=other & "B"';
    const value = fixture({book:{author, series, title:'Название <script>bad()</script>', serno:12}});
    const result = await value.detail({user:'actual-user'});
    assert.deepStrictEqual(result.links.map(link => link.label), [author, series + ' #12']);
    for (const link of result.links) {
        const url = new URL(link.href, 'http://example.test');
        assert.strictEqual(url.searchParams.get('user'), 'actual-user');
        assert.strictEqual(url.searchParams.size, 2);
    }
    assert.strictEqual(new URL(result.links[0].href, 'http://example.test').searchParams.get('author'), '=' + author);
    assert.strictEqual(new URL(result.links[1].href, 'http://example.test').searchParams.get('series'), '=' + series);
    assert.ok(!/<(?:img|script)\b/i.test(result.html), 'Metadata must stay text inside trusted anchors');
    const sparse = fixture({book:{author:undefined, series:undefined, serno:0, size:undefined, genre:undefined}});
    const sparseResult = await sparse.detail();
    assert.strictEqual(sparseResult.links.length, 0);
    assert.strictEqual(sparseResult.entry.$$array('author').length, 0);
    assert.ok(!sparseResult.html.includes('undefined'));
}

async function testAuthorViewsAreIndependentAndLazy() {
    const value = fixture();
    const page = value.pages.get('author');
    let previews = 0, biographies = 0;
    page.webWorker.getBookPreview = async() => {
        previews++;
        return {bookPreview:{annotation:'Описание книги'}};
    };
    page.webWorker.getAuthorInfo = async() => {
        biographies++;
        return {authorInfo:{text:'Текст & биография'}};
    };
    for (let i = 0; i < 102; i++) value.books.push({...value.book, series:'Название ' + i, _uid:'id' + i});
    value.books.push({...value.book, title:'Язык', series:'', _uid:'single', date:'2026-12-01'});
    value.books.push({...value.book, genre:'det', series:'Скрытая', _uid:'hidden'});
    const args = {author:'=Стругацкий Аркадий', genre:'sf', user:'reader-one'};
    const read = async extra => page.body(value.request('author', {...args, ...extra}));
    const menu = readXml(await read({}));
    assert.deepEqual(menu.$$array('feed/entry').map(e => e.text('/title')), [
        'Книги по сериям (103)', 'Книги по алфавиту (105)', 'Книги вне серий (1)', 'По дате поступления (105)', 'Об авторе',
    ]);
    const one = readXml(await read({view:'series'}));
    const next = one.$$array('feed/link').find(link => link.attrs().rel === 'next');
    const params = Object.fromEntries(new URL(he.decode(next.attrs().href), 'http://localhost').searchParams);
    assert.deepEqual(params, {...args, view:'series', page:'2'});
    const two = readXml(await read(params));
    const collections = [one,two].flatMap(doc => doc.$$array('feed/entry').map(e => e.text('/title')).filter(t => t.startsWith('Серия:')));
    assert.equal(new Set(collections).size, 40);
    assert.equal(previews, 0);
    assert.equal(biographies, 0);
    const alReader = readXml(await page.body({...value.request('author',params), headers:{'user-agent':'AlReaderX'}}));
    assert.equal(alReader.$$array('feed/entry').length, 20);
    assert.equal(two.$$array('feed/entry').length, 20);
    page.config.opds.pageEntries = true;
    const legacy = readXml(await read(params));
    assert.deepEqual(legacy.$$array('feed/entry').slice(20).map(e => e.text('/title')), ['[Предыдущая страница]', '[Следующая страница]']);
    assert.deepEqual(legacy.$$array('feed/link').map(l=>l.attrs()), two.$$array('feed/link').map(l=>l.attrs()));
    page.config.opds.pageEntries = false;
    assert.deepEqual(alReader.$$array('feed/link').map(l=>l.attrs()), two.$$array('feed/link').map(l=>l.attrs()));
    const books = readXml(await read({view:'books'}));
    assert.equal(previews, 20);
    assert(!books.$$array('feed/entry').some(e => e.text('/title').startsWith('Серия:')));
    const single = readXml(await read({view:'standalone'}));
    assert.equal(single.text('feed/entry/id'), 'single');
    assert.equal(single.text('feed/entry/content'), 'Описание книги');
    assert.equal(readXml(await read({view:'recent'})).text('feed/entry/id'), 'single');
    const bio = readXml(await read({view:'about'}));
    assert.equal(he.decode(bio.text('feed/entry/content')), 'Текст & биография');
    assert.equal(biographies, 1);
    const [document, back] = bio.$$array('feed/entry');
    assert.equal(he.decode(document.text('/summary')), 'Текст & биография');
    assert.equal(back.text('/title'), 'К книгам автора');
    const download = document.attrs('/link');
    assert.equal(download.type, 'application/fb2+xml');
    assert.equal(download.rel, 'http://opds-spec.org/acquisition');
    const fileArgs = Object.fromEntries(new URL(he.decode(download.href), 'http://localhost').searchParams);
    assert.equal(fileArgs.user, args.user);
    assert.equal(fileArgs.genre, args.genre);
    const fb2 = await page.body(value.request('author', fileArgs), {
        set(key, type) {assert.equal(key, 'Content-Type'); assert.equal(type, 'application/fb2+xml');},
    });
    assert.match(fb2, /<p>Текст &amp; биография<\/p>/);
    page.config.opdsVersion = 2;
    const series = await read({view:'series'});
    assert.equal(series.navigation.length, 100);
    assert(series.links.some(link => link.rel === 'next' && link.href.includes('v2page=2')));
    assert.equal((await read({view:'series', v2page:'2'})).navigation.length, 3);
    assert.equal((await read({view:'books', v2page:'2'})).publications.length, 5);
    assert.equal((await read({view:'about'})).metadata.description, 'Текст & биография');
}

async function testAlReaderXInlinePreview() {
    const value = fixture();
    const page = value.pages.get('series');
    const calls = [];
    for (let i = 3; i <= 21; i++) value.books.push({...value.book, _uid:'book-' + i, serno:i + 1});
    page.webWorker.getBookPreview = async uid => {
        calls.push(uid);
        return {bookPreview:{annotation:'Описание <' + uid + '> & текст', publishedYear:uid === 'one' ? '2018' : ''}};
    };
    const req = value.request('series', {series:'=' + value.book.series, user:'reader'});
    req.opdsUser = {id:'reader'};
    // Disabled globally: no client loads list annotations regardless of User-Agent.
    page.config.opds = {...page.config.opds, listAnnotations:false, listAnnotationsTimeoutMs:null};
    const disabled = readXml(await page.body({...req, headers:{'user-agent':'AlReaderX'}}));
    assert.strictEqual(calls.length, 0);
    const disabledBook = disabled.$$array('feed/entry').find(entry => entry.text('/id') === 'one');
    assert.ok(!disabledBook.text('/dc:issued'), 'The INPX addition date is not the publication year');
    assert.ok(!(disabledBook.text('/content') || '').includes('Описание'));
    assert.equal(he.decode(disabledBook.text('/content')), 'Серия: Мир & «Полдень» · Том 2');
    assert(disabled.$$array('feed/link').some(link => link.attrs().rel === 'next'));
    assert.equal(disabled.$$array('feed/entry').length, 20);
    // Enabled globally: ordinary OPDS 1.2 clients (without AlReaderX User-Agent) get inline previews and 20-book pages.
    page.config.opds = {...page.config.opds, listAnnotations:true};
    const first = readXml(await page.body(req));
    assert.strictEqual(calls.length, 20);
    assert.equal(first.$$array('feed/entry').length, 20);
    const firstBook = first.$$array('feed/entry').find(entry => entry.text('/id') === 'one');
    assert.strictEqual(he.decode(firstBook.text('/content')), 'Год: 2018\n\nСерия: Мир & «Полдень» · Том 2\n\nОписание <one> & текст');
    assert.equal(firstBook.text('/dc:issued'), '2018');
    const links = firstBook.$$array('/link').map(link => link.attrs());
    assert.deepEqual(disabledBook.$$array('/link').map(link => link.attrs()), links);
    const download = links.find(link => link.rel === 'http://opds-spec.org/acquisition');
    assert.strictEqual(new URL(he.decode(download.href), 'http://localhost').searchParams.get('user'), 'reader');
    const next = first.$$array('feed/link').map(link => link.attrs()).find(link => link.rel === 'next');
    const query = Object.fromEntries(new URL(he.decode(next.href), 'http://localhost').searchParams);
    assert.strictEqual(query.user, 'reader');
    const second = readXml(await page.body({...req, ...value.request('series', query)}));
    assert.strictEqual(calls.length, 21);
    assert.strictEqual(new Set(calls).size, 21);
    assert(second.$$array('feed/entry').some(entry => entry.text('/id') === 'book-21'));
}

async function testOpdsConfigurableListTimeout() {
    const value = fixture();
    const page = value.pages.get('series');
    const req = value.request('series', {series:'=' + value.book.series});
    let calls = 0;
    page.webWorker.getBookPreview = () => {
        calls++;
        return new Promise(resolve => setTimeout(() => resolve({bookPreview:{annotation:'Описание книги'}}), 250));
    };
    page.config.opds.listAnnotationsTimeoutMs = 100;
    const short = await page.body(req);
    assert.strictEqual(calls, 1);
    assert(!short.includes('Описание книги'));
    assert.strictEqual(readXml(short).$$array('feed/entry').length, 2);

    page.config.opds.listAnnotationsTimeoutMs = 2000;
    const full = await page.body(req);
    assert.strictEqual(calls, 3);
    assert.strictEqual(full.split('Описание книги').length - 1, 2);
}

async function testOpdsDisconnectStopsListWithoutCancellingSharedPreview() {
    const value = fixture();
    const page = value.pages.get('series');
    const req = value.request('series', {series:'=' + value.book.series});
    req.socket = new EventEmitter();
    let calls = 0, finish;
    const shared = new Promise(resolve => { finish = resolve; });
    page.webWorker.getBookPreview = () => {
        calls++;
        setImmediate(() => req.socket.emit('close'));
        return shared;
    };
    const response = await page.body(req);
    assert.strictEqual(calls, 1);
    assert.strictEqual(req.socket.listenerCount('close'), 0);
    const book = readXml(response).$$array('feed/entry').find(entry => entry.text('/id') === 'one');
    assert(book.$$array('/link').some(link => link.attrs().rel === 'http://opds-spec.org/acquisition'));
    finish({bookPreview:{annotation:'shared'}});
    assert.strictEqual((await shared).bookPreview.annotation, 'shared');
}

async function testPageLinksInSearchAndReviews() {
    const value = fixture(), user = 'reader & 2';
    const base = value.pages.get('series');
    const search = Object.assign(Object.create(require('../server/core/opds/SearchPage').prototype), base, {id:'search'});
    const reviews = Object.assign(Object.create(require('../server/core/opds/BookExtrasPage').prototype), base, {id:'book-reviews', kind:'reviews'});
    base.webWorker.bookSearch = async() => ({found:[value.book], totalFound:41});
    base.webWorker.getBookReviews = async() => Array.from({length:41}, () => ({text:'Отзыв'}));
    for (const [page, name, args] of [[search, 'search', {type:'title', term:'A & B', genre:'sf'}], [reviews, 'book/reviews', {uid:'one'}]]) {
        for (const enabled of [false, true]) {
            page.config.opds.pageEntries = enabled;
            const xml = readXml(await page.body(value.request(name, {...args, user, page:'2'})));
            const links = xml.$$array('feed/link').map(l => l.attrs()).filter(l => ['previous','next'].includes(l.rel));
            assert.deepEqual(links.map(l => l.rel), ['previous','next']);
            for (const [i, link] of links.entries()) {
                const url = new URL(he.decode(link.href), 'http://localhost');
                assert.equal(url.pathname, value.root + '/' + name);
                assert.deepEqual(Object.fromEntries(url.searchParams), {...args, user, page:i ? '3' : '1'});
            }
            const folders = xml.$$array('feed/entry').filter(e => ['previous','next'].includes(e.text('/id')));
            assert.deepEqual(folders.map(e => e.attrs('/link').href), enabled ? links.map(l => l.href) : []);
        }
    }
}

async function testSearchEscapingAndNavigationScope() {
    const SearchPage = require('../server/core/opds/SearchPage');
    const value = fixture({book:{author:'Smith & Sons', series:'A < B'}});
    const page = Object.assign(Object.create(SearchPage.prototype), value.pages.get('series'), {id:'search'});
    page.config.opds.listAnnotations = false;
    page.webWorker.bookSearch = async() => ({found:[value.book], totalFound:1});
    const result = await page.body(value.request('search', {type:'title', term:'book'}));
    assert(result.includes('Smith &amp; Sons'));
    assert(result.includes('A &lt; B'));
    for (const type of ['author','series']) {
        let offset;
        page.webWorker.search = async(field, query) => {
            offset = query.offset;
            return {found:[{id:'one',[field]:'Example',bookCount:1}],totalFound:1};
        };
        const xml = await page.body(value.request('search', {type,term:'Ex',page:'-2',genre:'sf'}));
        assert.strictEqual(offset, 0);
        assert(xml.includes('&amp;genre=sf'));
    }
}

module.exports = [testPageLinksInSearchAndReviews, testAuthorViewsAreIndependentAndLazy, testSearchEscapingAndNavigationScope, testAlReaderXInlinePreview, testOpdsConfigurableListTimeout, testOpdsDisconnectStopsListWithoutCancellingSharedPreview,
    testOpdsBookDescriptionLinksAndAuthorUris, testOpdsBookNavigationPreservesProfileAcrossFeeds,
    testOpdsFb2AuthorsAndMultipleSeriesAreClickable, testOpdsFb2YearWithoutPublicationInfo,
    testOpdsBookNavigationEscapesMetadataAndHandlesMissingValues];
