const BasePage = require('./BasePage');
const utils = require('../utils');

class AuthorPage extends BasePage {
    constructor(config) {
        super(config);

        this.id = 'author';
        this.title = 'Авторы';
    }

    async authorView(req, query, books) {
        const name = query.author.slice(1);
        const json = this.config.opdsVersion === 2;
        const key = json ? 'v2page' : 'page';
        const view = req.query.view || (Object.hasOwn(req.query, key) ? 'standalone' : '');
        const result = {title:this.escape(name), entry:[]};
        if (!books.length) return result;
        const nav = (title, args) => {
            const options = {req, href:'/author', query:{author:query.author, genre:query.genre, ...args}};
            const link = args.view === 'about' ? this.acqLink(options) : this.navLink(options);
            return this.makeEntry({id:link['*ATTRS'].href, title, link});
        };
        if (view === 'about') {
            const {authorInfo} = await this.webWorker.getAuthorInfo('', name);
            const biography = String(authorInfo?.text || '').trim().slice(0, 128000);
            const text = this.escape(biography || 'Сведения об авторе отсутствуют');
            result.title = this.escape(name + ' — Об авторе');
            result.subtitle = text;
            if (biography) {
                const href = this.scopedHref(this.opdsRoot + '/author', req, {
                    author:query.author, genre:query.genre, view:'about', format:'fb2',
                });
                const link = this.makeLink({href, rel:'http://opds-spec.org/acquisition', type:'application/fb2+xml'});
                result.entry.push(this.makeEntry({id:link['*ATTRS'].href, title:'Биография · ' + name, link}));
            }
            result.entry.push(nav('К книгам автора', {}));
            const content = {'*ATTRS':{type:'text'}, '*TEXT':text};
            Object.assign(result.entry[0], {content, summary:content});
            return result;
        }
        const byTitle = (a, b) => (a.title || '').localeCompare(b.title || '', 'ru') || (a.ext || '').localeCompare(b.ext || '');
        const standalone = book => !book.series?.trim();
        if (['recent', 'books', 'standalone'].includes(view)) {
            const label = {recent:'По дате поступления', books:'Книги по алфавиту', standalone:'Книги вне серий'};
            result.title = this.escape(name + ' — ' + label[view]);
            if (view === 'standalone') books = books.filter(standalone);
            books.sort(view === 'recent'
                ? (a, b) => String(b.date || '').localeCompare(a.date || '') || byTitle(a, b)
                : byTitle);
            result.entry = books.map(book => this.makeBookEntry(book, {
                id:book._uid, title:`${book.title || 'Без названия'} (${book.ext})`,
                link:this.acqLink({req, href:'/book', query:{uid:book._uid}}),
                content:{'*ATTRS':{type:'text'}, '*TEXT':this.escape(this.bookAuthor(book.author))},
            }));
            return result;
        }
        const series = new Map();
        let singles = 0;
        for (const book of books) {
            if (standalone(book)) singles++;
            else series.set(book.series.toLowerCase(), book.series);
        }
        if (view !== 'series') {
            for (const [title, next, count] of [
                ['Книги по сериям', 'series', series.size],
                ['Книги по алфавиту', 'books', books.length],
                ['Книги вне серий', 'standalone', singles],
                ['По дате поступления', 'recent', books.length],
            ]) {
                if (count) result.entry.push(nav(`${title} (${count})`, {view:next}));
            }
            result.entry.push(nav('Об авторе', {view:'about'}));
            return result;
        }
        result.title = this.escape(name + ' — Книги по сериям');
        const size = this.pageSize(req, 100);
        const requested = Math.max(1, Number.parseInt(req.query[key], 10) || 1);
        const current = json ? Math.min(requested, Math.max(1, Math.ceil(series.size / size))) : requested;
        const sorted = [...series.values()].sort((a, b) => a.localeCompare(b, 'ru'));
        for (const title of sorted.slice((current - 1) * size, current * size))
            result.entry.push(nav('Серия: ' + title, {series:title}));
        result.link = this.baseLinks(req);
        this.addPageLinks(result.link, result.entry, current, current * size < sorted.length,
            number => this.scopedHref(req.originalUrl, req, {[key]:number}));
        return result;
    }

    sortSeriesBooks(seriesBooks) {
        seriesBooks.sort((a, b) => {
            const dserno = (a.serno || Number.MAX_VALUE) - (b.serno || Number.MAX_VALUE);
            const dtitle = a.title.localeCompare(b.title);
            const dext = a.ext.localeCompare(b.ext);
            return (dserno ? dserno : (dtitle ? dtitle : dext));        
        });

        return seriesBooks;
    }

    async body(req, res) {
        const result = {};

        const query = {
            author: req.query.author || '',
            series: req.query.series || '',
            genre: req.query.genre || '',
            del: '0',
            
            all: req.query.all || '',
            depth: 0,
        };
        query.depth = query.author.length + 1;

        if (query.author == '___others') {
            query.author = '';
            query.depth = 1;
            query.others = true;
        }

        const restriction = await this.getRestriction(req);
        const entry = [];
        if (query.series) {
            //книги по серии
            const bookList = await this.webWorker.getSeriesBookList(query.series, {}, restriction);

            if (bookList.books) {
                let books = bookList.books;
                const booksAll = this.filterBooks(books);
                const filtered = (query.all ? booksAll : this.filterBooks(books, query));
                const sorted = this.sortSeriesBooks(filtered);

                if (booksAll.length > filtered.length) {
                    entry.push(
                        this.makeEntry({
                            id: 'all_series_books',
                            title: '[Все книги серии]',
                            link: this.navLink({
                                req,
                                href: `/${this.id}?author=${encodeURIComponent(query.author)}` +
                                    `&series=${encodeURIComponent(query.series)}&all=1`}),
                        })
                    );
                }

                for (const book of sorted) {
                    const title = `${book.serno ? `${book.serno}. `: ''}${book.title || 'Без названия'} (${book.ext})`;

                    entry.push(
                        this.makeBookEntry(book, {
                            id: book._uid,
                            title,
                            link: this.acqLink({req, href: `/book?uid=${encodeURIComponent(book._uid)}`}),
                            content: {
                                '*ATTRS': {type: 'text'},
                                '*TEXT': this.bookAuthor(book.author),
                            },
                        })
                    );
                }
            }
        } else if (query.author && query.author[0] == '=') {
            const {books = []} = await this.webWorker.getAuthorBookList(0, query.author.slice(1), {}, restriction);
            const view = await this.authorView(req, query, this.filterBooks(books, query));
            if (req.query.view === 'about' && req.query.format === 'fb2') {
                if (!view.entry.some(e => e.link['*ATTRS'].type === 'application/fb2+xml'))
                    throw Object.assign(new Error('Биография не найдена'), {status:404});
                res.set('Content-Type', 'application/fb2+xml');
                const paragraphs = view.subtitle.split(/\r?\n/).filter(s => s.trim()).map(s => `<p>${s}</p>`).join('');
                return '<?xml version="1.0" encoding="UTF-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">'
                    + '<description><title-info><genre>nonf_biography</genre><author><nickname>INPX Web</nickname></author>'
                    + `<book-title>${view.title}</book-title><lang>ru</lang></title-info></description><body><section>${paragraphs}</section></body></FictionBook>`;
            }
            return this.makeBody(view, req);
        } else {
            if (query.depth == 1 && !query.genre && !query.others) {
                entry.push(
                    this.makeEntry({
                        id: 'select_genre',
                        title: '[Выбрать жанр]',
                        link: this.navLink({req, href: `/genre?from=${this.id}`}),
                    })
                );
            }

            //навигация по каталогу
            const queryRes = await this.opdsQuery('author', query, '[Остальные авторы]', 0, restriction);

            for (const rec of queryRes) {
                const e = {
                    id: rec.id,
                    title: this.bookAuthor(rec.title),
                    link: this.navLink({req, href: `/${this.id}?author=${rec.q}&genre=${encodeURIComponent(query.genre)}`}),
                };

                let countStr = '';
                if (rec.count)
                    countStr = `${rec.count} автор${utils.wordEnding(rec.count, 0)}${(query.genre ? ' (в выбранном жанре)' : '')}`;
                if (!countStr && rec.bookCount && !query.genre)
                    countStr = `${rec.bookCount} книг${utils.wordEnding(rec.bookCount, 8)}`;

                if (countStr) {
                    e.content = {
                        '*ATTRS': {type: 'text'},
                        '*TEXT': countStr,
                    };
                }

                entry.push(this.makeEntry(e));
            }
        }

        result.entry = entry;
        return this.makeBody(result, req);
    }
}

module.exports = AuthorPage;
