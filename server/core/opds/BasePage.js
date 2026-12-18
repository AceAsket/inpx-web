const _ = require('lodash');
const he = require('he');
const utils = require('../utils');

const WebWorker = require('../WebWorker');//singleton
const XmlParser = require('../xml/XmlParser');
const inlinePreviews = require('./InlinePreviews');
const {match: catalogMatch} = require('../../../shared/CatalogSearch');

const spaceChar = String.fromCodePoint(0x00B7);
const emptyFieldValue = '?';
const maxUtf8Char = String.fromCodePoint(0xFFFFF);
const ruAlphabet = 'абвгдеёжзийклмнопрстуфхцчшщъыьэюя';
const enAlphabet = 'abcdefghijklmnopqrstuvwxyz';
const enruArr = (ruAlphabet + enAlphabet).split('');
const enru = new Set(enruArr);
const ruOnly = new Set(ruAlphabet.split(''));

class BasePage {
    static atomEntryType = 'application/atom+xml;type=entry;profile=opds-catalog';

    constructor(config) {        
        this.config = config;

        this.webWorker = new WebWorker(config);
        this.rootTag = 'feed';
        this.opdsRoot = config.opdsRoot;

        this.showDeleted = false;
    }

    escape(s) {
        //костыль для koreader, не понимает hex-экранирование вида &#x27;
        return he.escape(s).replace(/&#x27;/g, '&#39;').replace(/&#x60;/g, '&#96;');
    }

    makeEntry(entry = {}) {
        if (!entry.id)
            throw new Error('makeEntry: no id');
        if (!entry.title)
            throw new Error('makeEntry: no title');

        entry.title = this.escape(entry.title);

        const result = {
            updated: (new Date()).toISOString().substring(0, 19) + 'Z',
        };

        return Object.assign(result, entry);
    }

    makeBookEntry(book, entry) {
        const result = this.makeEntry(entry);
        result[require('./JsonFeed').bookRecord] = book;
        if (this.config?.opdsVersion !== 2 && book && entry.link) result.link = [].concat(entry.link, this.atomEntryLink(entry.id));
        return result;
    }

    atomEntryLink(uid, req, rel = 'alternate') {
        return this.makeLink({href:this.scopedHref(this.opdsRoot + '/book/entry', req, {uid}),
            rel, type:BasePage.atomEntryType});
    }

    myEntry(req = null) {
        return this.makeEntry({
            id: this.id,
            title: this.title, 
            link: this.navLink({href: `/${this.id}`, req}),
        });
    }

    makeLink(attrs) {
        attrs.href = this.escape(attrs.href);
        return {'*ATTRS': attrs};
    }

    scopedHref(href, req = null, query = {}) {
        const [base, rawQuery = ''] = String(href || '').split('?');
        const params = new URLSearchParams(rawQuery);

        if (req && req.query && req.query.user && !params.has('user') && !Object.prototype.hasOwnProperty.call(query || {}, 'user'))
            params.set('user', req.query.user);

        for (const [key, value] of Object.entries(query || {})) {
            if (value === undefined || value === null || value === '') {
                params.delete(key);
            } else {
                params.set(key, String(value));
            }
        }

        const queryString = params.toString();
        return (queryString ? `${base}?${queryString}` : base);
    }

    searchTemplateHref(req = null) {
        const params = [];
        const scopeUser = this.getScopeUserId(req);

        params.push('term={searchTerms}');
        if (scopeUser)
            params.push(`user=${encodeURIComponent(scopeUser)}`);

        return `${this.opdsRoot}/search?${params.join('&')}`;
    }

    getScopeUserId(req) {
        return String((req && req.query && req.query.user) || '').trim();
    }

    navLink(attrs) {
        return this.makeLink({
            href: this.scopedHref((attrs.hrefAsIs ? attrs.href : `${this.opdsRoot}${attrs.href || ''}`), attrs.req, attrs.query),
            rel: attrs.rel || 'subsection',
            type: 'application/atom+xml;profile=opds-catalog;kind=navigation',
        });
    }

    acqLink(attrs) {
        return this.makeLink({
            href: this.scopedHref((attrs.hrefAsIs ? attrs.href : `${this.opdsRoot}${attrs.href || ''}`), attrs.req, attrs.query),
            rel: attrs.rel || 'subsection',
            type: 'application/atom+xml;profile=opds-catalog;kind=acquisition',
        });
    }

    downLink(attrs) {
        if (!attrs.href)
            throw new Error('downLink: no href');
        if (!attrs.type)
            throw new Error('downLink: no type');

        return this.makeLink({
            href: attrs.href,
            rel: 'http://opds-spec.org/acquisition',
            type: attrs.type,
            ...(attrs.title ? {title:this.escape(attrs.title)} : {}),
        });
    }

    imgLink(attrs) {
        if (!attrs.href)
            throw new Error('imgLink: no href');

        return this.makeLink({
            href: attrs.href,
            rel: `http://opds-spec.org/image${attrs.thumb ? '/thumbnail' : ''}`,
            type: attrs.type || 'image/jpeg',
        });
    }

    baseLinks(req, selfAcq = false) {
        const scopeQuery = (this.getScopeUserId(req) ? {user: this.getScopeUserId(req)} : {});
        const result = [
            this.makeLink({href: this.scopedHref(`${this.opdsRoot}/opensearch`, req), rel: 'search', type: 'application/opensearchdescription+xml'}),
            this.makeLink({href: this.searchTemplateHref(req), rel: 'search', type: 'application/atom+xml'}),

            this.navLink({rel: 'start', req, query: scopeQuery}),
        ];
        
        if (selfAcq) {
            result.push(this.acqLink({rel: 'self', href: req.originalUrl, hrefAsIs: true, req}));
        } else {
            result.push(this.navLink({rel: 'self', href: req.originalUrl, hrefAsIs: true, req}));
        }

        return result;
    }

    pageSize(req, fallback) {
        return inlinePreviews.isAtom(this.config) ? inlinePreviews.pageSize : fallback;
    }

    addPageLinks(links, entries, current, more, hrefFor) {
        for (const [show, number, rel, title] of [
            [current > 1, current - 1, 'previous', '[Предыдущая страница]'],
            [more, current + 1, 'next', '[Следующая страница]'],
        ]) {
            if (!show) continue;
            const href = hrefFor(number);
            links.push(this.navLink({href, hrefAsIs:true, rel}));
            // Only old Atom clients need the same target as a browsable folder.
            if (inlinePreviews.isAtom(this.config) && this.config.opds?.pageEntries === true)
                entries.push(this.makeEntry({id:rel, title, link:this.navLink({href, hrefAsIs:true})}));
        }
    }

    makeBody(content, req) {
        if (inlinePreviews.isAtom(this.config) && this.id !== 'book'
            && typeof this.webWorker?.getGenreTree === 'function'
            && content.entry?.some(entry => entry[require('./JsonFeed').bookRecord])) {
            return inlinePreviews.prepare(content, req, this).then(prepared => this.renderBody(prepared, req));
        }
        return this.renderBody(content, req);
    }

    renderBody(content, req, legacy = false) {
        if (!legacy) {
            const native = require('./RustFeed');
            if (req?.[native.requested]) {
                const fallback = ()=>this.renderBody(content,req,true);
                if (this.config?.opdsVersion === 2) {
                    const base = this.makeEntry({id:this.id,title:this.title});
                    return native.prepare(Object.assign(base,content),req,this,fallback);
                }
                return require('./RustAtom').prepare(this.atomDocument(content,req),req,this,fallback);
            }
        }
        // Keep the checked profile when following any catalog/book navigation.
        // Some legacy page builders omit req when constructing their links.
        if(this.getScopeUserId(req)) {
            const root=this.opdsRoot||this.config.opdsRoot||'/opds';
            const scope=link=>{
                const attrs=link?.['*ATTRS'];if(!attrs?.href)return link;
                const href=he.decode(attrs.href),pathname=href.split('?')[0];
                if(pathname!==root&&!pathname.startsWith(root+'/'))return link;
                if(new URLSearchParams(href.split('?')[1]||'').has('user'))return link;
                const value=this.scopedHref(href,req);
                return value===href?link:{...link,'*ATTRS':{...attrs,href:this.escape(value)}};
            };
            const links=value=>Array.isArray(value)?value.map(scope):value?scope(value):value;
            content={...content,...(content.link?{link:links(content.link)}:{}),
                entry:(content.entry||[]).map(entry=>({...entry,...(entry.link?{link:links(entry.link)}:{})}))};
        }
        content = require('./Progress').decorate(content,req,this.id==='reading-progress');
        if (this.config?.opdsVersion !== 2) content = require('./Compatibility').decorate(content, this.config);
        if (this.config?.opdsVersion === 2) {
            const base = this.makeEntry({id:this.id,title:this.title});
            return require('./JsonFeed').makeFeed(Object.assign(base,content),req,this);
        }
        return new XmlParser().fromObject(this.atomDocument(content,req)).toString({format:true});
    }

    atomDocument(content,req) {
        const namespaces = {
            'xmlns': 'http://www.w3.org/2005/Atom',
            'xmlns:dc': 'http://purl.org/dc/terms/',
            'xmlns:opds': 'http://opds-spec.org/2010/catalog',
        };

        if (this.rootTag === 'entry') {
            if (!content.entry.length) throw Object.assign(new Error('Книга не найдена'), {status:404});
            return {entry:{'*ATTRS':namespaces, ...content.entry[0]}};
        }
        const base = this.makeEntry({id:this.id,title:this.title});
        base['*ATTRS'] = namespaces;
        if (!content.link)
            base.link = this.baseLinks(req);

        return {[this.rootTag]:Object.assign(base,content)};
    }

    async body() {
        throw new Error('Body not implemented');
    }

    // -- stuff -------------------------------------------
    async getRestriction(req) {
        const profileGenreFilter = require('../../../shared/ProfileGenreFilter');
        let user = req?.opdsUser || req?.profileAccessIdentity?.user || null;
        if (!user && this.webWorker?.readingListStore) {
            try {
                user = await this.webWorker.readingListStore.getUser('default');
            } catch (e) {
                user = null;
            }
        }
        return profileGenreFilter.normalizeFilter(user?.genreFilter, {isAdmin: !!user?.isAdmin});
    }

    async search(from, query, restriction = null) {
        const result = [];
        const queryRes = await this.webWorker.search(from, query, restriction);

        for (const row of queryRes.found) {
            const rec = {
                id: row.id,
                title: (row[from] || 'Без автора'),
                q: `=${encodeURIComponent(row[from])}`,
                bookCount: row.bookCount,
            };

            result.push(rec);
        }

        return result;
    }

    async opdsQuery(from, query, otherTitle = '[Другие]', prevLen = 0, restriction = null) {
        const queryRes = await this.webWorker.opdsQuery(from, query, restriction);
        let count = 0;
        for (const row of queryRes.found)
            count += row.count;

        const others = [];
        let result = [];
        if (count <= 50) {
            //конец навигации
            return await this.search(from, query, restriction);
        } else {
            let len = 0;
            const enResult = [];
            for (const row of queryRes.found) {
                const value = row.value;
                len += value.length;

                let rec;
                if (row.count == 1) {
                    rec = {
                        id: row.id,
                        title: row.name,
                        q: `=${encodeURIComponent(row.name)}`,
                        bookCount: row.bookCount,
                    };
                } else {
                    rec = {
                        id: row.id,
                        title: `${value.toUpperCase().replace(/ /g, spaceChar)}~`,
                        q: encodeURIComponent(value),
                        count: row.count,
                    };
                }
                if (query.depth > 1 || enru.has(value[0]) ) {
                    //такой костыль из-за проблем с локалями в pkg
                    //русский язык всегда идет первым!
                    if (ruOnly.has(value[0]))
                        result.push(rec)
                    else
                        enResult.push(rec);
                } else {
                    others.push(rec);
                }
            }

            result = result.concat(enResult);

            if (query[from] && query.depth > 1 && result.length < 10 && len > prevLen) {
                //рекурсия, с увеличением глубины, для облегчения навигации
                const newQuery = _.cloneDeep(query);
                newQuery.depth++;
                return await this.opdsQuery(from, newQuery, otherTitle, len);
            }
        }

        if (!query.others && others.length)
            result.unshift({id: 'other', title: otherTitle, q: '___others', count: others.length});

        return (!query.others ? result : others);
    }

    //скопировано из BaseList.js, часть функционала не используется
    filterBooks(books, query = {}) {
        const s = query;

        const splitAuthor = (author) => {
            if (!author) {
                author = emptyFieldValue;
            }

            const result = author.split(',');
            if (result.length > 1)
                result.push(author);

            return result;
        };

        const filterBySearch = (bookValue, searchValue) => {
            if (!searchValue)
                return true;

            if (!bookValue)
                bookValue = emptyFieldValue;

            bookValue = bookValue.toLowerCase();
            if (searchValue[0] !== '~')
                searchValue = searchValue.toLowerCase();

            //особая обработка префиксов
            if (searchValue[0] == '=') {

                searchValue = searchValue.substring(1);
                return bookValue.localeCompare(searchValue) == 0;
            } else if (searchValue[0] == '*') {

                searchValue = searchValue.substring(1);
                return bookValue !== emptyFieldValue && bookValue.indexOf(searchValue) >= 0;
            } else if (searchValue[0] == '#') {

                searchValue = searchValue.substring(1);
                if (!bookValue)
                    return false;
                return bookValue !== emptyFieldValue && !enru.has(bookValue[0]) && bookValue.indexOf(searchValue) >= 0;
            } else if (searchValue[0] == '~') {//RegExp

                searchValue = searchValue.substring(1);
                const re = utils.checkSearchRegExp(searchValue);
                return re.test(bookValue);
            } else if (searchValue[0] == emptyFieldValue) {
                return bookValue.localeCompare(searchValue) >= 0 && bookValue.localeCompare(searchValue + maxUtf8Char) <= 0;
            } else {
                //те же правила, что и в DbSearcher: слова с окончаниями, «ё/е», смешанные латиница и кириллица
                return catalogMatch(bookValue, searchValue);
            }
        };

        return books.filter((book) => {
            //author
            let authorFound = false;
            const authors = splitAuthor(book.author);
            for (const a of authors) {
                if (filterBySearch(a, s.author)) {
                    authorFound = true;
                    break;
                }
            }

            //genre
            let genreFound = !s.genre;
            if (!genreFound) {
                const searchGenres = new Set(s.genre.split(','));
                const bookGenres = book.genre.split(',');

                for (let g of bookGenres) {
                    if (!g)
                        g = emptyFieldValue;

                    if (searchGenres.has(g)) {
                        genreFound = true;
                        break;
                    }
                }
            }

            //lang
            let langFound = !s.lang;
            if (!langFound) {
                const searchLang = new Set(s.lang.split(','));
                langFound = searchLang.has(book.lang || emptyFieldValue);
            }

            //date
            let dateFound = !s.date;
            if (!dateFound) {
                const date = this.queryDate(s.date).split(',');
                let [from = '0000-00-00', to = '9999-99-99'] = date;

                dateFound = (book.date >= from && book.date <= to);
            }

            //librate
            let librateFound = !s.librate;
            if (!librateFound) {
                const searchLibrate = new Set(s.librate.split(',').map(n => parseInt(n, 10)).filter(n => !isNaN(n)));
                librateFound = searchLibrate.has(book.librate);
            }

            return (this.showDeleted || !book.del)
                && authorFound
                && filterBySearch(book.series, s.series)
                && filterBySearch(book.title, s.title)
                && genreFound
                && langFound
                && dateFound
                && librateFound
            ;
        });
    }

    bookAuthor(author) {
        if (author) {
            let a = author.split(',');
            return a.slice(0, 3).join(', ') + (a.length > 3 ? ' и др.' : '');
        }

        return '';
    }

    authorNames(value) {
        return (Array.isArray(value) ? value : String(value || '').split(','))
            .map(name => String(name || '').trim()).filter(Boolean);
    }

    async getGenres(restriction = null) {
        const profileGenreFilter = require('../../../shared/ProfileGenreFilter');
        let result;
        if (!this.genres) {
            const res = await this.webWorker.getGenreTree();

            result = {
                genreTree: res.genreTree,
                genreMap: new Map(),
                genreSection: new Map(),
            };

            for (const section of result.genreTree) {
                result.genreSection.set(section.name, section.value);

                for (const g of section.value)
                    result.genreMap.set(g.value, g.name);
            }

            this.genres = result;
        } else {
            result = this.genres;
        }

        if (profileGenreFilter.isActive(restriction)) {
            const filteredTree = profileGenreFilter.filterGenreTree(restriction, result.genreTree);
            const filteredSection = new Map();
            const filteredMap = new Map();
            for (const section of filteredTree) {
                filteredSection.set(section.name, section.value);
                for (const g of section.value)
                    filteredMap.set(g.value, g.name);
            }
            return {
                genreTree: filteredTree,
                genreMap: filteredMap,
                genreSection: filteredSection,
            };
        }

        return result;
    }
}

module.exports = BasePage;
