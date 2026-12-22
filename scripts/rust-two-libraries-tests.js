const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const {join} = require('node:path');
const {connect, signIn, waitFor, zip} = require('./rust-events-tests');
const Fb2Parser = require('../server/core/fb2/Fb2Parser');

const ids = ['north', 'south'];
const password = 'two-libraries-fixture';
const picture = name => fs.readFile(join(__dirname, '..', 'client', 'assets', name));

async function fixture(directory, runtimeDirectory = directory) {
    const first = await picture('pwa-icon-192.png');
    const second = await picture('reader-icon-192.png');
    const replacement = await picture('pwa-icon-512.png');
    const books = [];
    const sources = [];
    for (const [i, id] of ids.entries()) {
        const library = join(directory, id);
        for (const folder of ['volumes', 'covers', 'images'])
            await fs.mkdir(join(library, folder), {recursive: true});
        // Same INPX row, archive name, libid, text member and picture IDs in both sources.
        const row = ['Same,Author:', 'sf:', 'Shared catalogue title', '', 0, 1, 512, 1, 0, 'fb2', '2026-11-18', 'en', 0, ''];
        const title = 'Manuscript from ' + id;
        const isbn = i === 0 ? '9780140328721' : '9783161484100';
        const fb2 = '<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><book-title>' +
            title + '</book-title><coverpage><image l:href="#cover"/></coverpage></title-info>' +
            '<publish-info><isbn>' + isbn + '</isbn></publish-info></description>' +
            '<body><section><p>' + title + '</p><image l:href="#figure"/></section></body></FictionBook>';
        const cover = i === 0 ? first : second, illustration = i === 0 ? second : first;
        await zip(join(library, 'library.inpx'), [['collection.info', id], ['books.inp', row.join('\x04') + '\n']]);
        await zip(join(library, 'volumes', 'books.zip'), [['1.fb2', fb2]]);
        await zip(join(library, 'covers', 'books.zip'), [['1', cover]]);
        await zip(join(library, 'images', 'books.zip'), [['1/figure', illustration]]);
        const libDir = runtimeDirectory + '/' + id;
        sources.push({id, name:id, type:'inpx', libDir, inpx:libDir + '/library.inpx'});
        books.push({id, title, isbn, cover, illustration, percent:0});
    }
    const config = {server:{host:'0.0.0.0',port:12380,root:'/reader'}, librarySources:sources, inpxCheckInterval:0};
    await fs.writeFile(join(directory, 'config.json'), JSON.stringify(config));
    return {books, replacement, directory};
}

async function verify(url, state, reindex) {
    const client = await connect(url, '/reader');
    try {
        const auth = await signIn(client, 'admin', password);
        const send = async(action, fields) => {
            const reply = await client.send(action, {...auth, ...fields});
            assert.equal(reply.error, undefined, action + ': ' + reply.error);
            return reply;
        };
        async function check() {
            const search = query => send('bookSearch', {query});
            const isbnJob = await client.send('start-isbn-index', auth);
            assert.ok(['running', 'ready'].includes(isbnJob.state), isbnJob.error);
            await waitFor(async() => (await send('get-background-tasks')).isbnIndex,
                index => index.state === 'ready', 'Two-source ISBN index did not finish');
            const pages = await Promise.all([0, 1].map(offset => search({del:'0', limit:1, offset})));
            assert.deepEqual(pages.map(page => page.totalFound), [2, 2]);
            assert.equal(new Set(pages.map(page => page.found[0]._uid)).size, 2);
            // The equivalent two-value filter takes the ordinary ranking path.
            for (const sourceId of ['', ...ids, 'absent']) {
                for (const lang of ['', 'en']) {
                    const query = {sourceId, lang, offset:0, limit:20};
                    const prepared = await search({...query, del:0});
                    const ordinary = await search({...query, del:'0,0'});
                    assert.equal(prepared.totalFound, ordinary.totalFound);
                    assert.deepEqual(prepared.found, ordinary.found);
                }
            }
            for (const book of state.books) {
                const result = await search({sourceId:book.id, del:'0'});
                assert.equal(result.totalFound, 1);
                const [row] = result.found;
                assert.equal(row.sourceId, book.id);
                if (book.uid) assert.equal(row._uid, book.uid);
                book.uid = row._uid;
                assert.deepEqual((await search({isbn:book.isbn})).found.map(item=>item._uid), [book.uid]);
                const fields = {bookUid:book.uid};
                const {bookInfo:card} = await send('get-book-info', {...fields, card:true, lazyExtras:true});
                assert.equal(card.galleryCount, 1);
                assert.equal(card.cover, '');
                const description = new Fb2Parser(card.fb2);
                assert.equal(description.bookInfo().titleInfo.bookTitle, book.title);
                assert.equal(description.$$array('/body').length, 0);
                assert.equal(description.$$array('/binary').length, 0);
                const gallery = await send('get-book-gallery', fields);
                assert.deepEqual(gallery.images.map(image => image.id), ['figure']);
                assert.deepEqual(Buffer.from(gallery.images[0].data, 'base64'), book.illustration);
                const endpoint = url + '/reader/reader-book?uid=' + encodeURIComponent(book.uid);
                const headers = {cookie:client.cookie, 'x-inpx-profile-token':auth.profileAccessToken, 'x-inpx-user-id':auth.userId};
                const lazy = await fetch(endpoint + '&images=lazy', {headers});
                assert.equal(lazy.status, 200);
                const {bookInfo:reader} = await lazy.json();
                assert.deepEqual(reader.lazyImages, [{id:'figure',width:192,height:192}]);
                const parsed = new Fb2Parser(reader.fb2);
                assert.equal(parsed.$$array('/body').length, 1);
                assert.equal(parsed.$$array('/binary').length, 0);
                const imageUrl = endpoint + '&version=' + encodeURIComponent(reader.contentVersion) + '&image=';
                const image = await fetch(imageUrl + '0', {headers});
                assert.equal(image.status, 200);
                assert.equal(image.headers.get('content-type'), 'image/png');
                assert.deepEqual(Buffer.from(await image.arrayBuffer()), book.illustration);
                assert.equal((await fetch(imageUrl + '1', {headers})).status, 404);
                assert.equal((await fetch(imageUrl + 'figure', {headers})).status, 400);
                assert.equal((await fetch(endpoint + '&version=stale&image=0', {headers})).status, 404);
                const {bookInfo} = await send('get-book-info', {...fields, readerOnly:true});
                assert.equal(bookInfo.lazyImages, undefined);
                assert.equal(new Fb2Parser(bookInfo.fb2).bookInfo().titleInfo.bookTitle, book.title);
                const cover = await fetch(url + bookInfo.cover);
                assert.equal(cover.status, 200);
                assert.deepEqual(Buffer.from(await cover.arrayBuffer()), book.cover);
                const {link} = await send('get-book-link', fields);
                const download = await fetch(url + link + '/raw');
                assert.equal(download.status, 200);
                const xml = await download.text();
                for (const content of [book.title, book.cover.toString('base64'), book.illustration.toString('base64')])
                    assert.ok(xml.includes(content), 'Wrong download for ' + book.id);
                assert.equal((await send('get-reader-state', fields)).progress.percent, book.percent);
            }
        }
        await check();
        if (reindex) {
            for (const [i, book] of state.books.entries()) {
                book.percent = i === 0 ? 0.29 : 0.71;
                const result = await send('update-reader-progress', {bookUid:book.uid, progress:{percent:book.percent}});
                assert.equal(result.progress.percent, book.percent);
            }
            const [north] = state.books;
            north.cover = state.replacement;
            await zip(join(state.directory, north.id, 'covers', 'books.zip'), [['1', north.cover]]);
            // Upgrade just the second source to LightLib v2. check() reuses the saved UID and progress.
            const south = state.books[1];
            const columns = ['AUTHOR','GENRE','TITLE','SERIES','SERNO','FILE','SIZE','PAGES','DEL','EXT',
                'DATE','LANG','RATE','IMAGES','YEAR','PUBLISHER','ISBN','KEYWORD'];
            const structure = columns.map((field, i) => i + ' ' + field + ';').join('\r\n');
            const row = ['Same,Author:', 'sf:', 'Shared catalogue title', '', 0, 1, 512, 225, 0, 'fb2',
                '2026-11-18', 'en', 0, 1, '2026', 'Press;City;2026', south.isbn, ''];
            await zip(join(state.directory, south.id, 'library.inpx'), [
                ['collection.info', south.id], ['structure.info', structure], ['version.inf', '20261101'],
                ['books.inp', row.join('\x04') + '\n'],
            ]);
            const status = async() => (await fetch(url + '/api/index-status')).json();
            const before = (await status()).indexUpdate.updatedAt;
            assert.equal((await send('admin-reindex')).started, true);
            await waitFor(status, result => result.ready && !result.updating && result.indexUpdate.updatedAt !== before,
                'Two-source reindex did not finish');
            await check();
        }
    } finally { client.close(); }
}

module.exports = {fixture, verify, password};
