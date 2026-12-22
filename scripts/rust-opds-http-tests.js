const assert = require('node:assert/strict');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {mkdir,mkdtemp,rm,writeFile} = require('node:fs/promises');
const http = require('node:http');
const {tmpdir} = require('node:os');
const {join,resolve} = require('node:path');
const {gunzipSync} = require('node:zlib');
const express = require('express');
const he = require('he');
const sax = require('sax');
const yazl = require('yazl');
const XmlParser = require('../server/core/xml/XmlParser');
const {start,opdsModelRequested} = require('../server/core/RustHttpServer');
const nativeFeed = require('../server/core/opds/RustFeed');
const {mount} = require('../server/core/opds/Compatibility');

const root = '/library/opds';
const v2 = root+'/v2';
const credential = 'Basic '+Buffer.from('alice:fixture').toString('base64');

async function fixture(binary, enableModel) {
    process.env.INPX_RUST_SERVER_BINARY = binary;
    const {page,book,entry,req:example} = require('./opds2-tests').fixture();
    const makeEntry = page.makeEntry.bind(page);
    page.makeEntry = value=>({...makeEntry(value),updated:'2026-11-16T12:34:56Z'});
    page.genreMap = new Map([['sf','Фантастика']]);
    const books = Array.from({length:205},(_,i)=>entry({...book,_uid:`${i} & ё!'()~`,ext:['fb2','mobi','epub','pdf','kfx','txt'][i%6]}));
    books[100].content = {'*ATTRS':{type:'html'},'*TEXT':page.escape('<P style="color:red">Описание &nbsp;<b>тест</b></P><svg><title>Другой текст</title></svg>&lt;p&gt;')};
    const app = express();
    const config = {...page.config,opdsVersion:1,opdsRoot:root,opds:{compatibility:'standard'}};
    const atom = Object.assign(Object.create(page),{config,opdsRoot:root});
    const open = Object.assign(Object.create(require('../server/core/opds/OpensearchPage').prototype),{opdsRoot:root});
    const items = [
        atom.makeEntry({id:'one',title:'Книга & «Север»',link:atom.acqLink({href:'/book?uid=one'}),
            author:{name:'Редактор',uri:atom.escape(root+'/author?author=Редактор')},
            content:{'*ATTRS':{type:'html'},'*TEXT':atom.escape('<p>Описание &amp; заметки.</p>')},
            category:{'*ATTRS':{term:'sf',label:'Фантастика'}},'dc:language':'ru'}),
        atom.makeEntry({id:12,title:'Серия',link:[atom.navLink({href:'/series?series=Мир'}),atom.downLink({href:'/book/series',type:'application/fb2+xml'})]}),
    ];
    app.get('/outside',(req,res)=>res.json({marker:req.headers['x-inpx-opds-model'] || null}));
    function authorize(req,res,next) {
        if (req.query.user) {
            if (req.headers.authorization!==credential) {
                res.set('WWW-Authenticate','Basic realm="inpx-web OPDS"').set('Cache-Control','no-store').status(401).end('Unauthorized');
                return;
            }
            req.opdsUser = example.opdsUser;
            res.set('Cache-Control','private, no-store').vary('Cookie').vary('Authorization');
        }
        if (opdsModelRequested(req)) req[nativeFeed.requested] = true;
        next();
    }
    function reply(result,res) {
        if (result[nativeFeed.prepared]) nativeFeed.send(result,res);
        else res.send(result);
    }
    app.use(root,authorize);
    mount(app,[root,root+'/title',root+'/opensearch',root+'/literals'],async(req,res)=>{
        if (req.path.endsWith('/opensearch')) {
            res.type('application/opensearchdescription+xml');
            reply(await open.body(req),res);
            return;
        }
        res.type('application/atom+xml');
        const entries = req.path.endsWith('/literals') ? [
            atom.makeEntry({id:'id & raw',title:'Редактор',content:{'*TEXT':'A & B > 4 &amp; уже экранировано'},
                category:{'*ATTRS':{label:'Серия "Мир" & Свет'}}}),
        ] : items;
        reply(atom.makeBody({entry:entries},req),res);
    },config);
    app.get(root+'/malformed-model',(req,res)=>res.set('x-inpx-opds-model','atom').type('text/plain').send('internal fixture'));
    app.get([v2,v2+'/title',v2+'/search',v2+'/book'],(req,res)=>{
        const bookRequest = req.path===v2+'/book';
        const renderer = Object.assign(Object.create(page),{id:bookRequest?'book':'title'});
        let entries = books;
        if (bookRequest) {
            entries = books.filter(row=>row.id===req.query.uid);
            if (!entries.length) {res.status(404).json({error:'Книга не найдена'});return;}
        }
        if (req.path===v2+'/search') entries = [];
        res.type(bookRequest?'application/opds-publication+json; charset=utf-8':'application/opds+json; charset=utf-8');
        reply(renderer.makeBody({entry:entries},req),res);
    });
    app.post(v2,(_req,res)=>res.sendStatus(405));
    const failures = [];
    const transport = await start(http.createServer(app),{
        server:{host:'127.0.0.1',port:0},opdsRoot:enableModel ? root : undefined,version:'test',
    },{onFailure:error=>failures.push(error)});
    return {url:`http://127.0.0.1:${transport.port}`,failures,config,stop:()=>transport.stop()};
}

function validateXml(text) {
    const nodes = [];
    const parser = sax.parser(true);
    parser.onerror = error=>{throw error;};
    parser.onopentag = node=>nodes.push(node);
    parser.write(text).close();
    return nodes;
}

async function checkAtom(before,after) {
    const auth = {authorization:credential};
    const path = root+'/title?user=alice';
    for (const location of [path,root+'/opensearch?user='+encodeURIComponent("à' & й")]) {
        const [old,current] = await Promise.all([before,after].map(site=>fetch(site.url+location,{headers:auth})));
        assert.equal(current.status,200);
        assert(!current.headers.has('x-inpx-opds-model'));
        assert(!current.headers.has('x-powered-by'));
        assert.equal(current.headers.get('content-type'),old.headers.get('content-type'));
        const [oldXml,xml] = await Promise.all([old.text(),current.text()]);
        assert.equal(xml,oldXml);
        const nodes = validateXml(xml);
        if (location === path) {
            assert(xml.includes('<title>◑ Книга &amp;'));
            assert(nodes.some(node=>node.name==='link' && node.attributes.href===root+'/book?uid=one&user=alice'));
        } else {
            const templates = nodes.filter(node=>node.name==='Url').map(node=>node.attributes.template);
            assert.deepEqual(templates,['title','author','series'].map(kind=>root+'/search?type='+kind+"&term={searchTerms}&user=%C3%A0'%20%26%20%D0%B9"));
        }
        const head = await fetch(after.url+location,{method:'HEAD',headers:auth});
        assert.equal(head.headers.get('etag'),current.headers.get('etag'));
        assert.equal(head.headers.get('content-length'),current.headers.get('content-length'));
        const conditional = await fetch(after.url+location,{headers:{...auth,'if-none-match':current.headers.get('etag'),'cache-control':'max-age=0'}});
        assert.equal(conditional.status,304);
    }
    assert.equal((await fetch(after.url+path,{method:'POST',headers:auth})).status,405);
    before.config.opds.compatibility = after.config.opds.compatibility = 'tolino';
    assert.equal((await fetch(after.url+path,{method:'POST'})).status,401);
    const [oldPost,post] = await Promise.all([before,after].map(site=>fetch(site.url+path,{
        method:'POST',headers:{...auth,'if-none-match':'*'},
    })));
    assert.equal(post.status,200);
    assert(!post.headers.has('x-powered-by'));
    const text = await post.text();
    assert.equal(text,await oldPost.text());
    assert(validateXml(text).some(node=>node.name==='link' && !node.attributes.rel && node.attributes.href?.includes('/series?')));
    const literals = validateXml(await (await fetch(after.url+root+'/literals')).text());
    assert.equal(literals.find(node=>node.name==='category').attributes.label,'Серия "Мир" & Свет');
    const invalid = await fetch(after.url+root+'/malformed-model');
    assert.equal(invalid.status,502);
    assert.equal(await invalid.text(),'Bad Gateway');
}

async function rawRequest(port,path,headers={},method='GET') {
    return new Promise((resolvePromise,reject)=>{
        const req = http.request({host:'127.0.0.1',port,path,method,headers},res=>{
            const chunks = [];
            res.on('data',chunk=>chunks.push(chunk));
            res.on('end',()=>resolvePromise({status:res.statusCode,headers:res.headers,body:Buffer.concat(chunks)}));
            res.on('error',reject);
        });
        req.on('error',reject);
        req.end();
    });
}

async function zipBuffer(files) {
    const zip = new yazl.ZipFile();
    const chunks = [];
    zip.outputStream.on('data', chunk => chunks.push(chunk));
    const done = once(zip.outputStream, 'end');
    for (const [name, data] of files) zip.addBuffer(Buffer.from(data), name);
    zip.end();
    await done;
    return Buffer.concat(chunks);
}

const standaloneBooks = [
    {ext:'fb2', series:'Цикл & музыка', position:1, year:'2018', annotation:'Первая & вторая.\n\nАбзац.'},
    {ext:'epub', series:'Цикл & музыка', position:2, year:'2013', annotation:'Аннотация EPUB'},
    {ext:'fb2'}, // Empty annotation and no series.
    {ext:'fb2', series:'Цикл', position:4}, // Missing archive member.
    {ext:'fb2', series:'Без номера'},
    {ext:'fb2', year:'1997'}, // A date attribute but no annotation.
    {ext:'fb2', annotation:'Без года'},
];

async function checkStandaloneBookCards(port, listAnnotations, pageEntries) {
    for (const [index, book] of standaloneBooks.entries()) {
        const title = 'Sample Book Title Number ' + index + ' For Gzip Verification';
        if (listAnnotations && [0, 2, 3].includes(index)) {
            // Before requesting details the first list can already establish
            // absence, even for an FB2 with no annotation or publication year.
            const first = await rawRequest(port, '/opds/search?' + new URLSearchParams({type:'title',term:title}));
            assert.equal(first.status, 200);
            assert.equal(validateXml(first.body.toString()).some(node => node.attributes.rel === 'http://opds-spec.org/image'), index === 3);
        }
        const listing = await rawRequest(port, '/opds/v2/title?' + new URLSearchParams({title:'=' + title}));
        const [item] = JSON.parse(listing.body).publications;
        if (listAnnotations && [0, 2, 3].includes(index)) {
            assert.equal(!!item.images?.length, index === 3);
        }
        assert.equal(item.metadata.description, undefined);
        const href = item.links.find(link => link.rel === 'self').href;
        const json = await rawRequest(port, href);
        assert.equal(json.status, 200);
        const card = JSON.parse(json.body);
        assert.equal(he.decode(card.metadata.description || ''), book.annotation || '');
        const series = card.metadata.belongsTo?.series?.[0];
        assert.equal(series?.name, book.series);
        assert.equal(series?.position, book.position);
        const atom = await rawRequest(port, '/opds/book' + new URL(href, 'http://localhost').search);
        assert.equal(atom.status, 200);
        const xml = atom.body.toString();
        const nodes = validateXml(xml);
        assert(nodes.some(node => node.attributes.rel === 'http://opds-spec.org/acquisition'));
        const hasImage = links => links.some(node => node.attributes.rel === 'http://opds-spec.org/image');
        if ([0, 2, 3].includes(index)) {
            // A completed FB2 description can prove absence. A missing member cannot.
            assert.equal(!!card.images?.length, index === 3);
            assert.equal(hasImage(nodes), index === 3);
        }
        const document = new XmlParser();
        document.fromString(xml);
        const volume = book.position ? ' · Том ' + book.position : '';
        const seriesLine = book.series && 'Серия: ' + book.series + volume;
        const expected = (book.year ? ['Год: ' + book.year, seriesLine, book.annotation] : [book.annotation, seriesLine])
            .filter(Boolean).join('\n\n');
        assert.equal(document.text('feed/entry/dc:issued') || '', book.year || '');
        assert.equal(he.decode(document.text('feed/entry/content') || ''), expected);

        const search = await rawRequest(port, '/opds/search?' + new URLSearchParams({type:'title',term:title}));
        assert.equal(search.status, 200);
        const reader = await rawRequest(port, '/opds/search?' + new URLSearchParams({type:'title',term:title}), {'user-agent':'AlReaderX'});
        assert.equal(reader.status, 200);
        assert.equal(search.body.toString(), reader.body.toString());
        const preview = new XmlParser();
        preview.fromString(search.body.toString());
        assert.equal(preview.text('feed/entry/dc:issued') || '', listAnnotations && book.year || '');
        assert.equal(he.decode(preview.text('feed/entry/content') || ''), listAnnotations ? expected : seriesLine || '');
        assert(validateXml(search.body.toString()).some(node => node.attributes.rel === 'http://opds-spec.org/acquisition'));
        if ([0, 2, 3].includes(index)) {
            assert.equal(hasImage(validateXml(search.body.toString())), index === 3);
            const refreshed = await rawRequest(port, '/opds/v2/title?' + new URLSearchParams({title:'=' + title}));
            assert.equal(!!JSON.parse(refreshed.body).publications[0].images?.length, index === 3);
        }
        const alternates = validateXml(search.body.toString()).filter(node => node.attributes.rel === 'alternate');
        assert.equal(alternates.length, 1);
        const [alternate] = alternates;
        assert.equal(alternate.attributes.type, 'application/atom+xml;type=entry;profile=opds-catalog');
        const full = await rawRequest(port, alternate.attributes.href);
        assert.equal(full.status, 200);
        assert(full.headers['content-type'].startsWith(alternate.attributes.type));
        const fullXml = full.body.toString();
        const [entry] = validateXml(fullXml);
        assert.equal(entry.name, 'entry');
        assert.equal(entry.attributes.xmlns, 'http://www.w3.org/2005/Atom');
        const publication = new XmlParser(); publication.fromString(fullXml);
        assert.equal(publication.text('entry/id'), document.text('feed/entry/id'));
        assert.equal(publication.text('entry/dc:issued') || '', book.year || '');
        assert.equal(he.decode(publication.text('entry/content') || ''), expected);
        if (index === 0) {
            const query = new URL(alternate.attributes.href, 'http://localhost').search;
            assert.equal((await rawRequest(port, '/opds/v2/book/entry' + query)).status, 404);
        }
    }
    assert.equal((await rawRequest(port, '/opds/book/entry?uid=missing')).status, 404);
    const fetchListing = async(path, headers) => {
        const result = await rawRequest(port, path, headers);
        assert.equal(result.status, 200);
        const xml = new XmlParser();
        xml.fromString(result.body.toString());
        return xml;
    };
    const bookIds = xml => xml.$$array('feed/entry').filter(entry => entry.$$array('/link')
        .some(link => link.attrs().rel === 'http://opds-spec.org/acquisition')).map(entry => entry.text('/id'));
    const authorPath = '/opds/author?' + new URLSearchParams({author:'=Кларк Артур Чарльз', genre:'sf'});
    const menu = await fetchListing(authorPath);
    const views = new Map(menu.$$array('feed/entry').map(item => {
        const href = he.decode(item.attrs('/link').href);
        const params = new URL(href, 'http://localhost').searchParams;
        assert.equal(params.get('genre'), 'sf');
        return [params.get('view'), href];
    }));
    assert.deepEqual([...views.keys()], ['series','books','standalone','recent','about']);
    assert.deepEqual(bookIds(menu), []);
    const seriesNames = [];
    for (const number of [1,2]) {
        const page = await fetchListing(views.get('series') + '&page=' + number);
        assert.deepEqual(bookIds(page), []);
        const names = page.$$array('feed/entry').map(e => e.text('/title')).filter(t => t.startsWith('Серия:'));
        assert.equal(names.length, number === 1 ? 20 : 2);
        seriesNames.push(...names);
    }
    assert.equal(new Set(seriesNames).size, 22);
    const alReader = {'user-agent':'AlReaderX'};
    for (const [view, count] of [['series',2],['books',3],['recent',3]]) {
        const path = views.get(view) + '&page=2';
        const xml = await fetchListing(path, alReader);
        assert.equal(xml.$$array('feed/entry').length, count + Number(pageEntries), view);
        const back = xml.$$array('feed/link').map(link => link.attrs()).find(link => link.rel === 'previous');
        const first = new URL(he.decode(back.href), 'http://localhost');
        assert.equal(first.searchParams.get('view'), view);
        assert.equal(first.searchParams.get('page'), '1');
        assert.equal(first.searchParams.get('genre'), 'sf');
        assert.equal(first.searchParams.get('author'), '=Кларк Артур Чарльз');
    }
    const singles = await fetchListing(views.get('standalone'));
    assert.equal(bookIds(singles).length, 1);
    assert.equal(he.decode(singles.text('feed/entry/content') || ''), listAnnotations ? 'Аннотация Кларка' : '');
    const byName = await fetchListing(views.get('books'));
    assert.equal(bookIds(byName).length, 20);
    assert(!byName.$$array('feed/entry').some(e => e.text('/title').startsWith('Серия:')));
    const more = byName.$$array('feed/link').find(link => link.attrs().rel === 'next');
    const last = await fetchListing(he.decode(more.attrs().href));
    assert.equal(new Set([...bookIds(byName), ...bookIds(last)]).size, 23);
    const recent = await fetchListing(views.get('recent'));
    assert.equal(bookIds(recent)[0], bookIds(singles)[0]);
    assert.notEqual(bookIds(byName)[0], bookIds(singles)[0]);
    const bio = await fetchListing(views.get('about'));
    assert.equal(he.decode(bio.text('feed/entry/content')), 'Биография & пример');
    const [document, back] = bio.$$array('feed/entry');
    assert.equal(he.decode(document.text('/summary')), 'Биография & пример');
    assert.equal(back.text('/title'), 'К книгам автора');
    const download = document.attrs('/link');
    assert.equal(download.rel, 'http://opds-spec.org/acquisition');
    assert.equal(download.type, 'application/fb2+xml');
    const href = he.decode(download.href);
    assert.equal(new URL(href,'http://localhost').searchParams.get('genre'), 'sf');
    const biography = await rawRequest(port, href);
    assert.equal(biography.status, 200);
    assert.match(biography.body.toString(), /<p>Биография &amp; пример<\/p>/);
    assert.equal((await rawRequest(port, href.replace('genre=sf', 'genre=det'))).status, 404);
    const v2 = async view => JSON.parse((await rawRequest(port, views.get(view).replace('/opds/', '/opds/v2/'))).body);
    const about = await v2('about');
    assert.equal(about.metadata.description, 'Биография & пример');
    assert.equal(about.navigation[0].type, 'application/fb2+xml');
    assert.deepEqual((await rawRequest(port,about.navigation[0].href)).body, biography.body);
    assert.equal((await v2('series')).navigation.length, 22);
    assert.equal((await v2('books')).publications.length, 23);
    assert.deepEqual(bookIds(await fetchListing(authorPath + '&page=1')), bookIds(singles));
    const otherGenre = await fetchListing(views.get('about').replace('genre=sf', 'genre=det'));
    assert.equal(otherGenre.$$array('feed/entry').length, 0);
    const seriesPath = '/opds/series?' + new URLSearchParams({series:'=Тома'});
    const first = await fetchListing('/opds/search?type=title&term=Sample');
    assert.equal(first.$$array('feed/entry').some(item => item.text('/title') === '[Следующая страница]'), pageEntries);
    const next = first.$$array('feed/link').map(link => link.attrs()).find(link => link.rel === 'next');
    assert(next);
    const second = await fetchListing(he.decode(next.href));
    assert.equal(bookIds(first).length, 20);
    assert.equal(bookIds(second).length, 5);
    assert.equal(new Set([...bookIds(first), ...bookIds(second)]).size, 25);

    // The series is stored backwards, with a deleted volume before the first page.
    const pages = await Promise.all([1, 2, 3].map(page => fetchListing(seriesPath + '&page=' + page)));
    assert.deepEqual(pages.map(xml => bookIds(xml).length), [20, 20, 1]);
    assert.equal(new Set(pages.flatMap(bookIds)).size, 41);
    for (const [i, xml] of pages.entries()) {
        const links = xml.$$array('feed/link').map(link => link.attrs());
        assert.equal(links.some(link => link.rel === 'previous'), i > 0);
        assert.equal(links.some(link => link.rel === 'next'), i < 2);
        const reader = await fetchListing(seriesPath + '&page=' + (i + 1), alReader);
        assert.deepEqual(bookIds(reader), bookIds(xml));
        const expected = bookIds(xml).length + (pageEntries ? (i === 1 ? 2 : 1) : 0);
        assert.equal(reader.$$array('feed/entry').length, expected);
        assert.equal(xml.$$array('feed/entry').length, expected);
        assert.deepEqual(reader.$$array('feed/link').map(link => link.attrs()), links);
    }
    const volumes = pages.flatMap(xml => xml.$$array('feed/entry')
        .map(entry => entry.text('/title')?.match(/Volume (\d+)/)?.[1]).filter(Boolean).map(Number));
    assert.deepEqual(volumes, Array.from({length:41}, (_, i) => i + 1));
}

async function checkConcurrentAnnotations(port, books, listAnnotations) {
    const readPage = async page => {
        const path = '/opds/search?type=title&term=Parallel&page=' + page;
        const response = await rawRequest(port, path);
        assert.equal(response.status, 200);
        const xml = new XmlParser();
        xml.fromString(response.body.toString());
        assert.equal(xml.$$array('feed/link').some(link => link.attrs().rel === 'next'), page === 1);
        const titles = [];
        for (const entry of xml.$$array('feed/entry')) {
            const title = entry.text('/title')?.match(/Parallel Preview \d+/)?.[0];
            if (!title) continue;
            assert.equal(entry.text('/content') || '', listAnnotations ? 'Annotation for ' + title : '');
            titles.push(title);
        }
        assert.equal(titles.length, 20);
        return titles;
    };
    // Both cold misses and cache hits must return complete, distinct pages.
    for (let pass = 0; pass < 2; pass++) {
        const pages = await Promise.all([readPage(1), readPage(2)]);
        assert.deepEqual(new Set(pages.flat()), new Set(books));
    }
}

async function checkTitleSubstringPagination(port) {
    const term = 'У ВЕЛИКОЙ РЕКИ';
    const ids = [];
    for (const [page, count] of [[1, 100], [2, 21]]) {
        const search = await rawRequest(port, '/opds/v2/search?' + new URLSearchParams({query:term, page}));
        assert.equal(search.status, 200);
        const feed = JSON.parse(search.body);
        assert.equal(feed.publications.length, count);
        assert.equal(feed.links.some(link => link.rel === 'next'), page === 1);
        for (const publication of feed.publications) {
            assert.match(publication.metadata.title, /На берегу великой реки/);
            assert(!publication.metadata.title.includes('удалена'));
            ids.push(publication.metadata.identifier);
        }
    }
    assert.equal(new Set(ids).size, 121);
}

async function checkStandaloneGzip(binary, listAnnotations = true, pageEntries = false) {
    const rootDir = await mkdtemp(join(tmpdir(),'inpx-opds-gzip-'));
    const dataDir = join(rootDir,'data');
    const libDir = join(rootDir,'lib');
    const inpxPath = join(rootDir,'fixture.inpx');
    let child;
    try {
        await Promise.all([mkdir(dataDir,{recursive:true}),mkdir(libDir,{recursive:true})]);
        const sampleBooks = Array.from({length:25}, (_, i) => 'Sample Book Title Number ' + i + ' For Gzip Verification');
        const parallelBooks = Array.from({length:40}, (_, i) => 'Parallel Preview ' + i);
        const riverBooks = Array.from({length:121}, (_, i) => 'На берегу великой реки ' + i);
        const deletedTitle = 'На берегу великой реки (удалена)';
        const volumes = Array.from({length:42}, (_, i) => 'Volume ' + (41-i));
        const authorBooks = Array.from({length:23}, (_, i) => 'Clarke ' + String(i).padStart(2, '0'));
        const lines = [...sampleBooks, ...parallelBooks, ...riverBooks, deletedTitle, ...volumes, ...authorBooks].map((title, i) => {
            if (title.startsWith('Clarke ')) {
                const single = title === 'Clarke 22';
                return ['Кларк,Артур,Чарльз:', 'sf', title, single ? '' : title, 0, 'clarke-' + title.slice(-2),
                    12345, 1000+i, 0, 'fb2', single ? '2026-03-01' : '2026-01-01', 'ru', ''].join('\x04');
            }
            const book = standaloneBooks[i] || {ext:'fb2'};
            if (title.startsWith('Volume ')) {
                const volume = Number(title.slice(7));
                return ['Test', 'sf', title, 'Тома', volume + 1, 'vol-' + volume, 12345, 1000+i,
                    Number(volume === 0), 'fb2', '2026-01-01', 'ru', ''].join('\x04');
            }
            return [i === 7 ? 'Parallel Author' : 'Author ' + i, 'sf', title,
                i === 8 ? 'Parallel Series' : book.series || '', book.position || 0, 'book-' + i, 12345, 1000+i, Number(title === deletedTitle), book.ext,
                '2026-01-01', 'ru', ''].join('\x04');
        }).join('\r\n') + '\r\n';
        const fb2 = annotation => '<FictionBook><description><title-info>' + annotation + '</title-info></description></FictionBook>';
        const epub = await zipBuffer([
            ['META-INF/container.xml','<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>'],
            ['content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:date>2013-04-07</dc:date><dc:description>Аннотация EPUB</dc:description></metadata></package>'],
        ]);
        await writeFile(inpxPath, await zipBuffer([['version.info','1\n'],['books.inp',lines]]));
        await mkdir(join(libDir,'authors'));
        const bioKey = require('node:crypto').createHash('md5').update('кларк артур чарльз').digest('hex');
        await writeFile(join(libDir,'authors','1.zip'), await zipBuffer([[bioKey + '.html','<p>Биография &amp; пример</p>']]));
        await writeFile(join(libDir,'books.zip'), await zipBuffer([
            ...authorBooks.map(title => ['clarke-' + title.slice(-2) + '.fb2',fb2('<annotation>Аннотация Кларка</annotation>')]),
            ['book-0.fb2',fb2('<date value="1989-12-01"/><annotation><p>Первая &amp; вторая.</p><p>Абзац.</p></annotation>')
                .replace('</description>', '<publish-info><year>2018</year></publish-info></description>')],
            ['book-1.epub',epub], ['book-2.fb2',fb2('')],
            ['book-5.fb2',fb2('<date value="1997-02-01"/>')],
            ['book-6.fb2',fb2('<date>0000</date><annotation>Без года</annotation>')],
            ...parallelBooks.map((title, i) => ['book-' + (i + sampleBooks.length) + '.fb2',
                '<FictionBook><description><title-info><annotation><p>Annotation for ' + title +
                '</p></annotation></title-info></description><body><section>' +
                '<p>Book text.</p>'.repeat(8000) + '</section></body></FictionBook>']),
        ]));

        const configPath = join(rootDir, 'config.json');
        await writeFile(configPath, JSON.stringify(pageEntries ? {opds:{listAnnotations, pageEntries}} : {}));
        child = spawn(binary,[
            '--standalone','--host=127.0.0.1','--port=0',
            '--config=' + configPath,
            `--data-dir=${dataDir}`,`--lib-dir=${libDir}`,`--inpx=${inpxPath}`,
            '--admin-login=admin','--admin-password=fixture-pass',
        ],{stdio:['ignore','pipe','pipe'], env:{...process.env, INPX_RESOURCE_REVIEWS:'1'}});

        let output = '';
        const port = await new Promise((resolvePort,rejectPort)=>{
            const timer = setTimeout(()=>rejectPort(new Error(`Standalone OPDS start timeout: ${output}`)),20000);
            const onData = chunk=>{
                output += chunk.toString();
                const match = output.match(/listening on 127\.0\.0\.1:(\d+)/);
                if (match) {
                    clearTimeout(timer);
                    resolvePort(Number(match[1]));
                }
            };
            child.stdout.on('data',onData);
            child.stderr.on('data',onData);
            child.once('exit',code=>{clearTimeout(timer);rejectPort(new Error(`Standalone exited ${code}: ${output}`));});
        });

        for (let attempt = 0; attempt < 100; attempt++) {
            const ready = await rawRequest(port,'/ready');
            if (ready.status === 200) break;
            await new Promise(r=>setTimeout(r,100));
        }
        assert.equal((await rawRequest(port,'/ready')).status,200);
        await checkConcurrentAnnotations(port, parallelBooks, listAnnotations);
        await checkStandaloneBookCards(port, listAnnotations, pageEntries);
        await checkTitleSubstringPagination(port);

        const raw = await rawRequest(port,'/opds/title',{'accept-encoding':'gzip;q=0'});
        assert.equal(raw.status,200);
        assert.equal(raw.headers['content-encoding'],undefined);
        assert.match(raw.headers.vary || '',/Accept-Encoding/i);
        assert(raw.body.length > 1024,'fixture OPDS XML must exceed 1024-byte gzip threshold');
        validateXml(raw.body.toString('utf8'));

        const gz = await rawRequest(port,'/opds/title',{'accept-encoding':'gzip, deflate'});
        assert.equal(gz.status,200);
        assert.equal(gz.headers['content-encoding'],'gzip');
        assert.match(gz.headers.vary || '',/Accept-Encoding/i);
        assert.notEqual(gz.headers.etag,raw.headers.etag);
        assert(gz.body.length < raw.body.length,'gzipped OPDS XML must be smaller than raw');
        assert.equal(Number(gz.headers['content-length']),gz.body.length);
        const inflated = gunzipSync(gz.body);
        assert.deepEqual(inflated,raw.body);

        const head = await rawRequest(port,'/opds/title',{'accept-encoding':'gzip'},'HEAD');
        assert.equal(head.status,200);
        assert.equal(head.headers['content-encoding'],'gzip');
        assert.equal(head.headers.etag,gz.headers.etag);
        assert.equal(head.headers['content-length'],gz.headers['content-length']);
        assert.equal(head.body.length,0);

        const cached = await rawRequest(port,'/opds/title',{'accept-encoding':'gzip','if-none-match':gz.headers.etag});
        assert.equal(cached.status,304);
        assert.equal(cached.headers['content-encoding'],undefined);

        const small = await rawRequest(port,'/opds/opensearch',{'accept-encoding':'gzip'});
        assert.equal(small.status,200);
        assert.equal(small.headers['content-encoding'],undefined);
        assert(small.body.length <= 1024);
    } finally {
        if (child && child.exitCode === null) {
            child.kill('SIGTERM');
            await Promise.race([once(child,'exit'),new Promise(r=>setTimeout(r,3000))]);
            if (child.exitCode === null) child.kill('SIGKILL');
        }
        await rm(rootDir,{recursive:true,force:true});
    }
}

async function main() {
    await new (require('../server/core/AppLogger'))().init({loggingEnabled:false});
    const binary = resolve(process.argv[2]);
    const before = await fixture(binary,false);
    const after = await fixture(binary,true);
    try {
        const auth = {authorization:credential};
        const page = v2+'/title?'+new URLSearchParams({user:'alice',v2page:2,term:'ё & ?+!*'});
        const uid = "100 & ё!'()~";
        for (const path of [page,v2+'/search?user=alice&query=none',v2+'/book?'+new URLSearchParams({uid,user:'alice'})]) {
            const responses = await Promise.all([before,after].map(site=>fetch(site.url+path,{headers:auth})));
            for (const response of responses) {
                assert.equal(response.status,200);
                assert(!response.headers.has('x-inpx-opds-model'));
                assert.equal(response.headers.get('cache-control'),'private, no-store');
                assert.match(response.headers.get('vary'),/Cookie, Authorization/);
            }
            assert(responses[0].headers.has('x-powered-by'));
            assert(!responses[1].headers.has('x-powered-by'),'Hyper builds the OPDS document');
            assert.equal(responses[0].headers.get('content-type'),responses[1].headers.get('content-type'));
            const bodies = await Promise.all(responses.map(response=>response.json()));
            assert.deepEqual(bodies[1],bodies[0],path);
            const get = responses[1];
            const head = await fetch(after.url+path,{method:'HEAD',headers:auth});
            assert.equal(head.status,200);
            assert.equal(head.headers.get('etag'),get.headers.get('etag'));
            assert.equal(head.headers.get('content-length'),get.headers.get('content-length'));
            assert.equal(await head.text(),'');
            const conditional = await fetch(after.url+path,{headers:{...auth,'if-none-match':get.headers.get('etag'),'cache-control':'max-age=0'}});
            assert.equal(conditional.status,304);
            assert.equal(await conditional.text(),'');
        }
        for (const method of ['GET','HEAD']) {
            const denied = await fetch(after.url+page,{method,headers:{'if-none-match':'*','x-inpx-opds-model':'1'}});
            assert.equal(denied.status,401);
            assert(!denied.headers.has('x-inpx-opds-model'));
            assert.match(denied.headers.get('www-authenticate'),/^Basic /);
        }
        const outside = await fetch(after.url+'/outside',{headers:{'x-inpx-opds-model':'1'}});
        assert.deepEqual(await outside.json(),{marker:null});
        const unreachableModel = await fetch(before.url+page,{headers:{...auth,'x-inpx-opds-model':'1'}});
        assert((await unreachableModel.json()).metadata,'A public request cannot enter model mode');
        assert.equal((await fetch(after.url+v2,{method:'POST'})).status,405);
        assert.equal((await fetch(after.url+v2+'/book?uid=missing',{headers:auth})).status,404);
        await checkAtom(before,after);
        assert.deepEqual([...before.failures,...after.failures],[]);
        await checkStandaloneGzip(binary);
        await checkStandaloneGzip(binary, false, true);
        console.log('Rust Atom, OpenSearch and OPDS 2 HTTP parity, Tolino, conditional requests, profile scopes and standalone OPDS gzip passed');
    } finally {await Promise.all([before.stop(),after.stop()]);}
}

main().catch(error=>{console.error(error);process.exitCode=1;});
