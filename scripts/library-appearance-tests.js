const assert = require('assert/strict');
const {LibraryRepository} = require('../client/components/Library/libraryRepository');
const model = require('../client/components/Library/libraryModel');
const catalog = require('../client/components/Library/catalogSearchModel');
const pagination = require('../client/components/Library/paginationModel');

const deferred = () => {let resolve, reject; const promise = new Promise((yes, no) => {resolve = yes; reject = no;}); return {promise, resolve, reject};};
function fixture() {
    const calls = [];
    const api = Object.fromEntries(['getMobileHome', 'getUserReadingLibrary', 'getReadingLists', 'getDiscoveryShelves'].map(name => [name, async(...args) => {
        calls.push({name, args});
        if (name === 'getMobileHome') return {reading: {items: [{bookUid: 'first'}]}, lists: [{id: 'list'}]};
        if (name === 'getUserReadingLibrary') return {items: [{bookUid: 'first'}]};
        if (name === 'getReadingLists') return {lists: [{id: 'list'}]};
        return {shelves: [{id: 'newest', items: [{_uid: 'first'}]}]};
    }]));
    let time = 0;
    const repository = new LibraryRepository(api, () => {}, () => time);
    const config = {currentUserId: 'one', profileAuthorized: true, clientApi: {features: ['mobileHome']}};
    const settings = {currentUserId: 'one', profileAccessToken: 'session-one'};
    repository.setContext(config, settings);
    return {repository, api, calls, config, settings, advance: value => {time += value;}};
}

async function testLibraryHomeCachesExpensiveShelvesAndRefreshesReadingIndependently() {
    const {repository, calls, advance} = fixture();
    await repository.loadHome();
    await repository.loadHome();
    assert.deepEqual(calls.map(call => call.name), ['getMobileHome', 'getDiscoveryShelves']);
    assert.equal(repository.state.shelves[0].books[0]._uid, 'first', 'Discovery uses the real server items contract');
    advance(31000);
    await repository.loadHome();
    assert.equal(calls.filter(call => call.name === 'getMobileHome').length, 2);
    assert.equal(calls.filter(call => call.name === 'getDiscoveryShelves').length, 1);
    await repository.loadHome({freshReading: true});
    assert.equal(calls.filter(call => call.name === 'getDiscoveryShelves').length, 1, 'Returning from the reader must not recalculate discovery');
    advance(15 * 60000);
    await repository.loadHome();
    assert.equal(calls.filter(call => call.name === 'getDiscoveryShelves').length, 2);
}

async function testLibraryHomeCoalescesConcurrentRefreshes() {
    const {repository, api} = fixture(), response = deferred();
    let requests = 0;
    api.getMobileHome = () => {requests++; return response.promise;};
    const first = repository.loadReading(), second = repository.loadReading(true);
    assert.equal(requests, 1);
    response.resolve({reading: {items: []}, lists: []});
    await Promise.all([first, second]);
    assert.equal(repository.state.readingLoading, false);
}

async function testLibraryHomeClearsPrivateDataAndRejectsLateProfileResponses() {
    const {repository, api, config} = fixture();
    await repository.loadHome();
    const response = deferred();
    api.getMobileHome = () => response.promise;
    const old = repository.loadReading(true);
    repository.setContext({...config, currentUserId: 'two'}, {currentUserId: 'two', profileAccessToken: 'session-two'});
    assert.equal(repository.state.reading, null);
    assert.deepEqual(repository.state.lists, []);
    assert.deepEqual(repository.state.shelves, []);
    api.getMobileHome = async() => ({reading: {items: [{bookUid: 'second'}]}, lists: []});
    await repository.loadReading();
    response.resolve({reading: {items: [{bookUid: 'private-first'}]}, lists: [{id: 'private-list'}]});
    await old;
    assert.equal(repository.state.reading.items[0].bookUid, 'second');
    assert.deepEqual(repository.state.lists, []);
}

async function testLibraryHomeProtectsProfileSwitchBeforeNewConfigArrives() {
    const {repository, config, calls} = fixture();
    await repository.loadHome();
    repository.setContext(config, {currentUserId: 'two', profileAccessToken: ''});
    assert.equal(repository.state.reading, null);
    assert.equal(repository.state.locked, true);
    const before = calls.length;
    await repository.loadHome();
    assert.equal(calls.length, before, 'No background request may use credentials during a profile switch');
}

async function testLibraryHomeFallbackDoesNotOpenLoginAndKeepsHistoryWhenListsFail() {
    const {repository, api, config, settings, calls} = fixture();
    repository.setContext({...config, clientApi: {}}, settings);
    api.getReadingLists = async() => {throw new Error('Lists unavailable');};
    await repository.loadHome();
    assert.equal(repository.state.reading.items[0].bookUid, 'first');
    assert.equal(repository.state.listsError, 'Lists unavailable');
    assert.equal(calls.some(call => call.name === 'getMobileHome'), false);
    assert.equal(calls.find(call => call.name === 'getUserReadingLibrary').args[1].suppressProfileLogin, true);
    assert.equal(calls.find(call => call.name === 'getDiscoveryShelves').args[1].suppressProfileLogin, true);
}

async function testLibraryHomeRetainsCachedShelvesOnFailureAndAllowsRetry() {
    const {repository, api} = fixture();
    await repository.loadShelves();
    api.getDiscoveryShelves = async() => {throw new Error('Network unavailable');};
    await repository.loadShelves(true);
    assert.equal(repository.state.shelves[0].id, 'newest');
    assert.equal(repository.state.shelvesError, 'Network unavailable');
    assert.equal(repository.state.shelvesLoading, false);
    api.getDiscoveryShelves = async() => ({shelves: []});
    await repository.loadShelves(true);
    assert.deepEqual(repository.state.shelves, []);
    assert.equal(repository.state.shelvesError, '');
}

async function testLibraryHomeShowsSignInForExpiredHistoryAndRecoversWithNewSession() {
    const {repository, api, config, settings} = fixture();
    await repository.loadHome();
    let requests = 0;
    api.getMobileHome = async() => {requests++; throw new Error('need_profile_login');};
    await repository.loadReading(true);
    assert.equal(repository.state.readingLoginRequired, true);
    assert.equal(repository.state.readingError, '', 'Authorization is not a retryable loading error');
    assert.equal(repository.state.reading, null); assert.deepEqual(repository.state.lists, []);
    assert.equal(repository.state.shelves[0].id, 'newest', 'Public shelves stay available');
    await repository.loadReading(true); assert.equal(requests, 1, 'Do not retry expired credentials in the background');
    repository.setContext(config, {...settings, profileAccessToken: 'renewed-session'});
    api.getMobileHome = async() => ({reading: {items: [{bookUid: 'restored'}]}, lists: []});
    await repository.loadReading();
    assert.equal(repository.state.readingLoginRequired, false);
    assert.equal(repository.state.reading.items[0].bookUid, 'restored');
    api.getMobileHome = async() => {throw new Error('Network unavailable');};
    await repository.loadReading(true);
    assert.equal(repository.state.readingLoginRequired, false);
    assert.equal(repository.state.reading.items[0].bookUid, 'restored', 'Network errors retain cached history');
    assert.equal(repository.state.readingError, 'Network unavailable');
}

async function testLibraryHomeRejectsLateLoginFailureAndClearsProtectedShelves() {
    const {repository, api, config, settings} = fixture(), response = deferred();
    api.getMobileHome = () => response.promise;
    const pending = repository.loadReading();
    repository.setContext({...config, currentUserId: 'two'}, {currentUserId: 'two', profileAccessToken: 'new-session'});
    api.getMobileHome = async() => ({reading: {items: [{bookUid: 'new-profile'}]}, lists: []});
    await repository.loadHome();
    response.reject(Object.assign(new Error('Sign in'), {code: 'need_profile_login'})); await pending;
    assert.equal(repository.state.readingLoginRequired, false);
    assert.equal(repository.state.reading.items[0].bookUid, 'new-profile');
    api.getDiscoveryShelves = async() => {throw Object.assign(new Error('Sign in'), {code: 'need_profile_login'});};
    await repository.loadShelves(true);
    assert.equal(repository.state.shelvesLoginRequired, true); assert.equal(repository.state.shelvesError, '');
    assert.deepEqual(repository.state.shelves, []);
    assert.equal(repository.state.reading.items[0].bookUid, 'new-profile');
    repository.setContext(config, settings); assert.equal(repository.state.shelvesLoginRequired, false);
}

async function testLibraryHomeRejectsLateShelvesAfterOptionsChange() {
    const {repository, api, config, settings} = fixture(), old = deferred();
    api.getDiscoveryShelves = () => old.promise;
    const first = repository.loadShelves();
    repository.setContext(config, {...settings, discoveryNewestLimit: 16});
    api.getDiscoveryShelves = async options => ({shelves: [{id: String(options.newestLimit)}]});
    await repository.loadShelves();
    old.resolve({shelves: [{id: 'old'}]}); await first;
    assert.equal(repository.state.shelves[0].id, '16');
}

async function testLibraryHomeDisabledDiscoveryAndProtectedProfileAvoidRequests() {
    const {repository, config, settings, calls} = fixture();
    repository.setContext({...config, discovery: {enabled: false}}, settings);
    await repository.loadShelves();
    assert.equal(calls.length, 0);
    assert.equal(repository.state.shelvesLoaded, true);
    repository.setContext({...config, profileAuthorized: false, profileLoginRequired: true}, settings);
    await repository.loadHome();
    assert.equal(calls.length, 0);
    assert.equal(repository.state.locked, true);
}

async function testLibraryHomePinsIgnoreOutdatedRepliesAndClearOnProfileChange() {
    const {repository, api, config, settings} = fixture();
    const pinConfig = {...config, clientApi: {features: ['mobileHome', 'overviewPinnedShelves']}};
    repository.setContext(pinConfig, settings);
    const old = deferred();
    api.getOverviewPinnedShelves = () => old.promise;
    const first = repository.loadPinnedShelves();
    repository.invalidatePinnedShelves();
    let calls = 0;
    api.getOverviewPinnedShelves = async() => {
        calls++;
        return {shelves: [{id: 'smart', title: 'Smart', books: []}, {id: 'ordinary', title: 'Ordinary', books: [{_uid: 'book'}]}]};
    };
    await repository.loadPinnedShelves();
    old.resolve({shelves: [{id: 'old'}]});
    await first;
    await repository.loadPinnedShelves();
    assert.equal(calls, 1);
    assert.deepEqual(repository.state.pinnedShelves.map(shelf => shelf.id), ['smart', 'ordinary']);
    const late = deferred();
    api.getOverviewPinnedShelves = () => late.promise;
    const pending = repository.loadPinnedShelves(true);
    repository.setContext({...pinConfig, profileAuthorized: false}, {...settings, profileAccessToken: ''});
    late.resolve({shelves: [{id: 'private'}]});
    await pending;
    assert.deepEqual(repository.state.pinnedShelves, []);
}

async function testLibraryBooksUseStructuredProgressStableIdsAndRealAvailability() {
    const items = [
        {bookUid: 'read', state: 'read', percent: 1, updatedAt: '2026-11-05'},
        {bookUid: 'hidden', hidden: true, percent: .2, updatedAt: '2026-11-06'},
        {bookUid: 'gone', unavailable: true, percent: .4, updatedAt: '2026-11-06'},
        {bookUid: 'current', percent: .34, updatedAt: '2026-11-04'},
        {bookUid: 'current', percent: .1, updatedAt: '2026-11-03'},
    ];
    const home = model.homeBooks(items);
    assert.equal(home.current.bookUid, 'current');
    assert.deepEqual(home.recent.map(book => book.bookUid), ['read']);
    const older = Array.from({length: 30}, (_, i) => ({bookUid: 'older-' + i, state: 'read', updatedAt: '2026-10-01'}));
    assert.deepEqual(model.homeBooks([...items, ...older]).recent, [items[0], ...older.slice(0, 23)]);
    assert.equal(model.progress({_readerProgress: {percent: .23}}), .23);
    assert.equal(model.progress({discoveryReason: '37% прочитано'}), null, 'Never parse UI text as reading state');
    assert.equal(model.readable({bookUid: 'a', ext: 'epub'}, {onlineReaderEnabled: true}), true);
    assert.equal(model.readable({bookUid: 'a', ext: 'epub'}, {onlineReaderEnabled: true, conversionEnabled:false}), false);
    assert.equal(model.readable({bookUid: 'a', ext: 'fb2'}, {onlineReaderEnabled: true}), true);
    assert.equal(model.readable({bookUid: 'a', ext: 'fb2', unavailable: true}, {onlineReaderEnabled: true}), false);
    assert.equal(model.readable({bookUid:'unknown',ext:'zip'},{onlineReaderEnabled:true,scanReaderEnabled:true}),false);
    for (const ext of ['PDF', 'djvu', 'djv']) {
        const scan = {bookUid:'scan',ext};
        const cfg = {onlineReaderEnabled:true,scanReaderEnabled:true};
        assert.equal(model.readable(scan, cfg), true);
        assert.equal(model.readable(scan, {onlineReaderEnabled:true}), false);
        assert.equal(model.readable(scan, {...cfg,onlineReaderEnabled:false}), false);
        assert.equal(model.ebookReaderUrl(scan, cfg), '');
    }
    assert.equal(model.coverUrl({bookUid: 'source:a/b'}, '/library/'), '/library/cover/by-uid?uid=source%3Aa%2Fb&cache=rc13');
    assert.equal(model.coverUrl({bookUid: 'source:a/b'}, '/library/', 'v1', true),
        '/library/cover/by-uid?uid=source%3Aa%2Fb&cache=v1&size=thumb');
    assert.equal(model.coverUrl({discoveryCoverUrl: '/signed?token=x'}, '', '', true), '/signed?token=x');
    const revision = '2026-11-18T10:00:00.000Z';
    assert.equal(model.coverUrl({bookUid: 'source:a/b'}, '/library/', revision),
        '/library/cover/by-uid?uid=source%3Aa%2Fb&cache=' + encodeURIComponent(revision));
    assert.equal(model.coverUrl({libid: 7, sourceId: 'other lib'}, '/library'), '/library/cover/other%20lib/7?cache=rc13');
    assert.deepEqual(Array.from(model.genreMapFromTree([{value: [{value: 'sf', name: 'Фантастика'}, {value: 'prose', name: 'Проза'}]}, {}])), [['sf', 'Фантастика'], ['prose', 'Проза']]);
}

async function testLibrarySearchPreservesMatchingModesAndNeverSearchesBlankWildcards() {
    for (const value of ['*Ася', '=Ася', 'Ася', '~^Ася', '?', '#Книга']) {
        const decoded = catalog.decodeText(value);
        assert.equal(catalog.encodeText(decoded.text, decoded.mode), value);
    }
    assert.equal(catalog.encodeText('   ', 'contains'), '');
    assert.equal(catalog.encodeText(null, 'exact'), '');
    assert.equal(catalog.encodeText('Тургенев', 'contains'), '*Тургенев');
    assert.equal(catalog.encodeText('Тургенев', 'exact'), '=Тургенев');
    assert.equal(catalog.canAutoSearch({title: {text: 'А'}}), false, 'A single typed letter cannot start an expensive substring search');
    assert.equal(catalog.canAutoSearch({title: {text: 'Ася'}, author: {text: 'Иван'}}), true);
    const original = {title: '*Ася', author: '*Иван', genre: 'prose', ext: 'fb2', hideCopies: true};
    const draft = catalog.filtersFrom(original);
    draft.ext = 'epub';
    assert.equal(original.ext, 'fb2', 'Editing a filter draft must not mutate the applied query');
    assert.equal(Object.hasOwn(draft, 'title'), false, 'Resetting filters keeps the title/author/series independent');
    const chips = catalog.activeFilters(original, new Map([['prose', 'Проза']]));
    assert(chips.some(chip => chip.label === 'Жанр: Проза'));
    assert(chips.some(chip => chip.label === 'Формат: FB2'));
    assert(chips.some(chip => chip.field === 'hideCopies'));
}

async function testOverviewSearchUsesEffectiveCatalogLanguageScope() {
    assert.deepEqual(catalog.effectiveCatalogScope(),{});
    assert.deepEqual(catalog.effectiveCatalogScope({}, {defaultsSet:false,langDefault:'en'}, {uiDefaults:{langDefault:'ru'}}),{lang:'ru'},
        'A first overview visit uses the same server defaults as the catalog');
    assert.deepEqual(catalog.effectiveCatalogScope({}, {defaultsSet:true,langDefault:'en'}, {uiDefaults:{langDefault:'ru'}}),{lang:'en'},
        'Applied browser settings take precedence after initialization');
    assert.deepEqual(catalog.effectiveCatalogScope({}, {langDefault:'en'}, {uiDefaults:{}}),{lang:'en'});
    assert.deepEqual(catalog.effectiveCatalogScope({lang:'uk',sourceId:'one',genre:'prose',ext:'fb2',title:'Old'},
        {defaultsSet:true,langDefault:'en'}),{lang:'uk',ext:'fb2',genre:'prose',sourceId:'one'});
    assert.deepEqual(catalog.effectiveCatalogScope({lang:''},{defaultsSet:true,langDefault:'ru'}),{},'An explicit all-language scope is not replaced by a default');
}

async function testLibraryDialogsSupportLazyInitialOpening() {
    const path = require('path');
    const {loadClient} = require('./catalog-list-filter-tests');
    for (const [name, method] of [['BookInfoDialog', 'init'], ['ReadingListsDialog', 'init'], ['UserProfilesDialog', 'loadProfiles'], ['SettingsDialog', '']]) {
        const Type = loadClient(path.resolve(__dirname, `../client/components/Search/${name}/${name}.vue`)).default;
        let loads = 0;
        const instance = {modelValue: true, dialogVisible: false, init() {loads++;}, loadProfiles() {loads++;}};
        Type.prototype.mounted.call(instance);
        assert.equal(instance.dialogVisible, true, `${name} must honor the first model value after lazy loading`);
        if (method) assert.equal(loads, 1, `${name} must populate its initial contents`);
    }
}

async function testLibraryPaginationHandlesLargeCatalogsWithoutUnboundedButtons() {
    for (const total of [0, 1, 7, 8, 33066, 1000000]) {
        for (const page of [1, 2, 4, 10, total - 1, total, total + 1]) {
            const max = pagination.pageLimit(total), current = pagination.boundedPage(page, max);
            const window = pagination.pageWindow(page, max), pages = window.filter(item => typeof item === 'number');
            assert(pages.includes(current), 'Current page must remain visible');
            assert.equal(pages[0], 1); assert.equal(pages.at(-1), max);
            assert(pages.every((value, index) => value >= 1 && value <= max && (!index || value > pages[index - 1])));
            assert(window.length <= 9, 'A million pages cannot produce a million controls');
        }
    }
    assert.equal(pagination.parsePage('999999', 33066), 33066);
    assert.equal(pagination.parsePage('0', 33066), 1);
    for (const invalid of ['', '-1', '2.5', '1e3', 'Infinity', 'NaN', '999999999999999999999']) assert.equal(pagination.parsePage(invalid, 33066), null);
}

async function testLibraryBookActionsHideUnsupportedReadingAndUnknownSize() {
    const {loadClient} = require('./catalog-list-filter-tests');
    const path = require('path');
    const Type = loadClient(path.resolve(__dirname, '../client/components/Library/BookActionsDialog.vue')).default;
    const value = new Type();
    value.$store = {state: {settings: {}, config: {onlineReaderEnabled: true, bookReadLink: '', conversionEnabled: true, conversionFormats: ['epub', 'pdf']}}};
    value.book = {_uid: 'one', ext: 'epub', size: 0};
    value.$route = {query: {lang: 'ru', sourceId: 'main'}};
    assert.deepEqual(value.fullCardTarget, {path: '/book', query: {lang: 'ru', sourceId: 'main', bookUid: 'one'}},
        'Preview retains an explicit full-card deep link and catalogue scope');
    assert.equal(value.canRead, false, 'An EPUB must not offer unsupported in-browser reading');
    value.$store.state.config.conversionFormats.push('fb2'); assert.equal(value.canRead, true, 'EPUB reading is offered when FB2 conversion is enabled');
    value.$store.state.config.conversionFormats.pop();
    assert.equal(value.sizeLabel, '', 'An unknown file size is not 0 KB');
    assert.deepEqual(value.downloadFormats.map(format => format.value), ['raw', 'pdf']);
    value.book.ext = 'fb2'; assert.equal(value.canRead, true);
    value.book.discoveryUrl = 'javascript:alert(1)'; assert.equal(value.externalUrl, '');
    value.book.discoveryUrl = 'https://example.org/book'; assert.equal(value.externalUrl, 'https://example.org/book');
    const events = [], errors = [];
    value.$emit = type => events.push(type);
    value.$root = {stdDialog: {alert: error => errors.push(error)}, notify: {success() {}}};
    value.api = {markReaderBooksRead: async() => {throw new Error('Save failed');}};
    assert.equal(await value.markBooksRead(['one'], true), false);
    assert.equal(value.readOverride, null); assert.deepEqual(events, []);
    value.api.markReaderBooksRead = async() => ({changedBooks: 1});
    assert.equal(await value.markBooksRead(['one'], true), true);
    assert.equal(value.markedRead, true); assert.deepEqual(events, ['updated']); assert.equal(errors.length, 1);
}

async function testUiThemesContrastModesAndReaderPreferences() {
    const uiThemes = require('../shared/UiThemes');
    const ReadingListStore = require('../server/core/ReadingListStore');

    assert.equal(uiThemes.UI_THEMES.length, 6);
    for (const theme of uiThemes.UI_THEMES) {
        for (const isDark of [false, true]) {
            const resolved = uiThemes.resolveThemeTokens(theme.id, isDark, '');
            assert.equal(resolved.id, theme.id);
            assert(uiThemes.contrastRatio(resolved.palette.text, resolved.palette.bg) >= 7,
                `${theme.id} (${isDark ? 'dark' : 'light'}) text must have high contrast on bg`);
            for (const accent of [...uiThemes.ACCENT_PRESETS.map(item => item.hex), '#ffee00', '#111830', '#777777']) {
                const {palette, accentInfo} = uiThemes.resolveThemeTokens(theme.id, isDark, accent);
                const ratios = [palette.bg, palette.surface, palette.surface2, palette.surface3, palette.fieldBg]
                    .filter(Boolean).map(bg => uiThemes.contrastRatio(palette.primary, bg));
                assert.equal(accentInfo.finalRatio, Math.min(...ratios));
                assert(accentInfo.finalRatio >= 4.5, `${theme.id}, dark=${isDark}, accent=${accent}: ${ratios}`);
                assert(uiThemes.contrastRatio(palette.onPrimary, palette.primary) >= 4.5);
            }
        }
    }

    const lightYellow = uiThemes.resolveThemeTokens('emerald', false, '#ffee00');
    assert.equal(lightYellow.accentInfo.adjusted, true);
    assert(lightYellow.accentInfo.finalRatio >= 4.5, 'Low-contrast light accent must be auto-adjusted to >= 4.5:1');
    const darkNavy = uiThemes.resolveThemeTokens('oled', true, '#111830');
    assert.equal(darkNavy.accentInfo.adjusted, true);
    assert(darkNavy.accentInfo.finalRatio >= 4.5, 'Low-contrast dark accent must be auto-adjusted to >= 4.5:1');
    const goodAccent = uiThemes.resolveThemeTokens('emerald', false, '#005148');
    assert.equal(goodAccent.accentInfo.adjusted, false);
    assert(goodAccent.accentInfo.finalRatio >= 4.5);

    assert.equal(uiThemes.resolveEffectiveDark('', false, true), false);
    assert.equal(uiThemes.resolveEffectiveDark('', true, false), true);
    assert.equal(uiThemes.resolveEffectiveDark('auto', false, true), true);
    assert.equal(uiThemes.resolveEffectiveDark('auto', true, false), false);
    assert.equal(uiThemes.resolveEffectiveDark('light', true, true), false);
    assert.equal(uiThemes.resolveEffectiveDark('dark', false, false), true);

    assert.equal(uiThemes.resolveStartPath('overview', '/my-books'), '/overview');
    assert.equal(uiThemes.resolveStartPath('catalog', '/my-books'), '/books');
    assert.equal(uiThemes.resolveStartPath('my-books', '/books'), '/my-books');
    assert.equal(uiThemes.resolveStartPath('last', '/my-books'), '/my-books');
    assert.equal(uiThemes.resolveStartPath('last', '/evil'), '/overview');
    assert.equal(uiThemes.normalizeBookClickAction('reader'), 'reader');
    assert.equal(uiThemes.normalizeBookClickAction('details'), 'details');
    assert.equal(uiThemes.normalizeBookClickAction('invalid'), 'actions');

    const readerModes = {
        emerald: ['light', 'dark'], graphite: ['light', 'dark'], indigo: ['light', 'dark'],
        sepia: ['sepia', 'warm-dark'], oled: ['light', 'oled'], eink: ['eink', 'eink'],
    };
    for (const {id} of uiThemes.UI_THEMES) {
        for (const saved of uiThemes.READER_THEMES) {
            for (const dark of [false, true]) {
                assert.equal(uiThemes.resolveReaderThemeForApp(saved, true, dark, id), readerModes[id][Number(dark)]);
                assert.equal(uiThemes.resolveReaderThemeForApp(saved, false, dark, id), saved);
            }
        }
    }

    const store = Object.create(ReadingListStore.prototype);
    const oledPrefs = store.normalizeReaderPreferences({theme: 'oled', followAppTheme: true});
    assert.equal(oledPrefs.theme, 'oled');
    assert.equal(oledPrefs.followAppTheme, true);
    const warmPrefs = store.normalizeReaderPreferences({theme: 'warm-dark'});
    assert.equal(warmPrefs.theme, 'warm-dark');
    assert.equal(warmPrefs.followAppTheme, false);
    const invalidPrefs = store.normalizeReaderPreferences({theme: 'neon'});
    assert.equal(invalidPrefs.theme, 'dark');

    // Reader 2.0 extended typography preferences (defaults, zero preservation, clamping)
    assert.equal(invalidPrefs.textAlign, 'justify');
    assert.equal(invalidPrefs.hyphens, false);
    assert.equal(invalidPrefs.letterSpacing, 0);
    assert.equal(invalidPrefs.paragraphIndent, 0);
    assert.equal(invalidPrefs.paragraphSpacing, 0.8);
    const typoPrefs = store.normalizeReaderPreferences({
        textAlign: 'left',
        hyphens: true,
        letterSpacing: 0.064,
        paragraphIndent: 1.5,
        paragraphSpacing: 0,
    });
    assert.equal(typoPrefs.textAlign, 'left');
    assert.equal(typoPrefs.hyphens, true);
    assert.equal(typoPrefs.letterSpacing, 0.06);
    assert.equal(typoPrefs.paragraphIndent, 1.5);
    assert.equal(typoPrefs.paragraphSpacing, 0);
    const clampedTypo = store.normalizeReaderPreferences({
        textAlign: 'center',
        letterSpacing: -2,
        paragraphIndent: 9,
        paragraphSpacing: 5,
    });
    assert.equal(clampedTypo.textAlign, 'justify');
    assert.equal(clampedTypo.letterSpacing, -0.04);
    assert.equal(clampedTypo.paragraphIndent, 3);
    assert.equal(clampedTypo.paragraphSpacing, 2);

    // Reader 2.0 bookmark highlight color + updateReaderBookmark lifecycle
    const fs = require('node:fs/promises');
    const os = require('node:os');
    const path = require('node:path');
    const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-reader2-'));
    try {
        const liveStore = new ReadingListStore({dataDir: tempDir});
        const added = await liveStore.addReaderBookmark('default', 'book-r2', {
            title: 'Глава 1',
            excerpt: 'Важная цитата',
            note: 'Первая мысль',
            color: 'Green',
            textOffset: 340,
            length: 13,
            percent: 0.2,
            sectionId: 'sec-1',
        });
        assert.equal(added.length, 1);
        assert.equal(added[0].color, 'green');
        assert.equal(added[0].textOffset, 340);
        assert.equal(added[0].length, 13);

        const updated = await liveStore.updateReaderBookmark('default', 'book-r2', added[0].id, {
            note: 'Уточнённая мысль',
            color: 'purple',
        });
        assert.equal(updated.length, 1);
        assert.equal(updated[0].note, 'Уточнённая мысль');
        assert.equal(updated[0].color, 'purple');
        assert.equal(updated[0].excerpt, 'Важная цитата');
        assert.equal(updated[0].textOffset, 340);

        const clearedColor = await liveStore.updateReaderBookmark('default', 'book-r2', added[0].id, {
            color: '',
        });
        assert.equal(clearedColor[0].color, undefined);
    } finally {
        await fs.rm(tempDir, {recursive: true, force: true});
    }

    // Reader 2.0 layout signature & Markdown export
    const {loadClient} = require('./catalog-list-filter-tests');
    const readerRoot = path.resolve(__dirname, '../client/components/Reader');
    const {layoutSignatureForPreferences} = loadClient(path.join(readerRoot, 'readerProgressUtils.js'));
    const sigBase = layoutSignatureForPreferences({fontSize: 18, lineHeight: 1.7});
    assert.notEqual(layoutSignatureForPreferences({fontSize: 18, lineHeight: 1.7, textAlign: 'left'}), sigBase);
    assert.notEqual(layoutSignatureForPreferences({fontSize: 18, lineHeight: 1.7, hyphens: true}), sigBase);
    assert.notEqual(layoutSignatureForPreferences({fontSize: 18, lineHeight: 1.7, letterSpacing: 0.05}), sigBase);
    assert.notEqual(layoutSignatureForPreferences({fontSize: 18, lineHeight: 1.7, paragraphIndent: 1.5}), sigBase);
    assert.notEqual(layoutSignatureForPreferences({fontSize: 18, lineHeight: 1.7, paragraphSpacing: 0.4}), sigBase);

    const {formatBookmarksMarkdown, sanitizeMarkdownFilename} = loadClient(path.join(readerRoot, 'readerBookmarksExport.js'));
    const md = formatBookmarksMarkdown({
        title: 'Дюна',
        author: 'Фрэнк Герберт',
        series: 'Хроники Дюны #1',
        contents: [{id: 'ch1', title: 'Глава 1'}],
        bookmarks: [
            {id: '2', sectionId: 'ch1', title: 'Глава 1', excerpt: 'Страх убивает разум.', note: 'Литания', color: 'yellow', percent: 0.12, createdAt: '2026-04-01T10:00:00Z'},
            {id: '1', sectionId: 'ch1', title: 'Глава 1', excerpt: 'Вода принадлежит племени.', note: '', color: 'blue', percent: 0.45, createdAt: '2026-04-01T11:00:00Z'},
        ],
    });
    assert(md.startsWith('# Дюна\n'));
    assert(md.includes('**Автор:** Фрэнк Герберт'));
    assert(md.includes('## Глава 1'));
    assert(md.includes('> Страх убивает разум.'));
    assert(md.includes('Литания'));
    assert(md.includes('🟡 Жёлтый'));
    assert(md.includes('🔵 Синий'));
    assert(md.indexOf('Страх убивает разум.') < md.indexOf('Вода принадлежит племени.'), 'Markdown export sorts in reading order');
    assert.equal(sanitizeMarkdownFilename('Книга: "Тест"?'), 'Книга Тест -notes.md'.replace(' -notes.md', '-notes.md'));
}

async function testQuoteExportFormats() {
    const {loadClient} = require('./catalog-list-filter-tests');
    const {quoteFile, quoteFormats} = loadClient(require.resolve('../client/components/Reader/readerBookmarksExport.js'));
    const bookmarks = [
        {percent:.6, title:'Страница 7', excerpt:'Финал', createdAt:'bad date'},
        {percent:.2, sectionId:'ch', textOffset:36, excerpt:'Вторая фраза', note:'[[Ссылка]]'},
        {percent:.2, sectionId:'ch', textOffset:2, excerpt:'Первая, "фраза"\r\nНа двух строках',
            note:' =1+2', color:'green', createdAt:'2026-04-04T10:00:00Z'},
        {percent:.1, title:'Обычная закладка', excerpt:'  ', note:'Без выделения'},
    ];
    const book = {title:'Книга: "Тест"?', author:'А. Автор', series:'Цикл #1', contents:[{id:'ch',title:'Начало'}], bookmarks};
    for (const ext of ['md', 'csv', 'txt']) {
        assert.equal(quoteFile({bookmarks:[bookmarks[3]]}, ext), null);
        const {name, text} = quoteFile(book, ext);
        assert.equal(name, 'Книга Тест-quotes.' + ext);
        for (const part of ['А. Автор', 'Цикл #1', 'Начало', 'Страница 7', '20%', 'Зелёный', '2026-04-04'])
            assert(text.includes(part), part);
        assert(!/Обычная закладка|Без выделения|bad date/.test(text));
        assert(text.indexOf('Первая') < text.indexOf('Вторая') && text.indexOf('Вторая') < text.indexOf('Финал'));
    }
    assert.equal(bookmarks[0].excerpt, 'Финал', 'Export does not reorder the displayed bookmarks');
    const csv = quoteFile(book, 'csv').text;
    assert(csv.startsWith('\uFEFF"Книга","Автор"'));
    assert(csv.includes(`"Первая, ""фраза""\r\nНа двух строках","'=1+2"`));
    // Test the CSV renderer independently of quoteFile's whitespace trimming.
    const rawCsv = quoteFormats.find(format => format.id === 'csv').render({
        ...book, rows:[{chapter:'Начало', percent:'20%', excerpt:'\t=1+2', note:'А\tБ', date:''}],
    });
    assert(rawCsv.includes(`"'\t=1+2","А\tБ"`));
    const md = quoteFile(book, 'md').text;
    assert.equal(md.split('## Начало').length, 2);
    assert(md.includes('> Первая, "фраза"\n> На двух строках'));
    assert(md.includes('\\[\\[Ссылка\\]\\]'));
    const txt = quoteFile(book, 'txt').text;
    assert(txt.includes('Заметка: =1+2') && txt.includes('[[Ссылка]]') && !txt.includes('## Начало'));
}

async function testReaderHighlightsDisambiguateRepeatedPhrasesAndPages() {
    const path = require('path');
    const {loadClient} = require('./catalog-list-filter-tests');
    const readerRoot = path.resolve(__dirname, '../client/components/Reader');
    const {
        selectHighlightMatch,
        computePagedHighlightBaseOffsets,
    } = loadClient(path.join(readerRoot, 'readerHighlightsUtils.js'));

    // 1. Scroll mode: repeated phrase highlights ONLY the targeted second occurrence
    const scrollText = 'Вступление. Важная фраза. Длинный промежуточный абзац без повторений и с разными словами для дистанции. Финал. Важная фраза.';
    const firstPos = scrollText.indexOf('Важная фраза');
    const secondPos = scrollText.lastIndexOf('Важная фраза');
    assert(secondPos > firstPos + 80);

    const pickSecond = selectHighlightMatch(scrollText, 'Важная фраза', {
        textOffset: secondPos,
        length: 'Важная фраза'.length,
        paged: false,
        baseOffset: 0,
    });
    assert.deepEqual(pickSecond, {start: secondPos, end: secondPos + 'Важная фраза'.length});

    const pickFirst = selectHighlightMatch(scrollText, 'Важная фраза', {
        textOffset: firstPos,
        length: 'Важная фраза'.length,
        paged: false,
        baseOffset: 0,
    });
    assert.deepEqual(pickFirst, {start: firstPos, end: firstPos + 'Важная фраза'.length});

    // 2. Paged mode: highlight on page 2 must NOT duplicate onto page 1 even if the same phrase appears on both pages
    const page0 = 'Первая страница текста. Повторяемая цитата здесь.';
    const page1 = 'Вторая страница текста. Повторяемая цитата здесь.';
    const docText = `${page0} ${page1}`;
    assert.deepEqual(computePagedHighlightBaseOffsets('Chapter 1 Body Chapter 1', ['', 'Chapter 1', 'Body Chapter 1']), [0, 0, 10]);
    const baseOffsets = computePagedHighlightBaseOffsets(docText, [page0, page1]);
    assert.deepEqual(baseOffsets, [0, page0.length + 1]);
    const streamed = {};
    computePagedHighlightBaseOffsets(docText, [page0], streamed);
    computePagedHighlightBaseOffsets(docText, [''], streamed);
    assert.deepEqual(computePagedHighlightBaseOffsets(docText, [page1], streamed),
        computePagedHighlightBaseOffsets(docText, [page0, '', page1]));

    const localOnPage1 = page1.indexOf('Повторяемая цитата');
    const globalOnPage1 = baseOffsets[1] + localOnPage1;

    const matchOnPage0 = selectHighlightMatch(page0, 'Повторяемая цитата', {
        textOffset: globalOnPage1,
        length: 'Повторяемая цитата'.length,
        paged: true,
        baseOffset: baseOffsets[0],
    });
    assert.equal(matchOnPage0, null, 'Page 0 must not highlight a quote whose offset belongs to page 1');

    const matchOnPage1 = selectHighlightMatch(page1, 'Повторяемая цитата', {
        textOffset: globalOnPage1,
        length: 'Повторяемая цитата'.length,
        paged: true,
        baseOffset: baseOffsets[1],
    });
    assert.deepEqual(matchOnPage1, {
        start: localOnPage1,
        end: localOnPage1 + 'Повторяемая цитата'.length,
    });

    // 3. Legacy bookmark without offset respects sectionId filtering
    const wrongSection = selectHighlightMatch(page0, 'Повторяемая цитата', {
        textOffset: -1,
        paged: true,
        sectionMismatch: true,
    });
    assert.equal(wrongSection, null);

    const scopedScroll = selectHighlightMatch(scrollText, 'Важная фраза', {
        textOffset: -1,
        paged: false,
        sectionRange: {start: secondPos - 10, end: scrollText.length},
    });
    assert.deepEqual(scopedScroll, {start: secondPos, end: secondPos + 'Важная фраза'.length});

    // 4. Regression (Chromium repro 26 -> 7): quote split across page boundary must NOT jump to an earlier occurrence
    const splitDoc = 'Начало важная фраза. Ещё. важная фраза. Конец.';
    assert.equal(splitDoc.indexOf('важная фраза'), 7);
    assert.equal(splitDoc.lastIndexOf('важная фраза'), 26);
    const splitPage0 = 'Начало важная фраза. Ещё. важная';
    const splitPage1 = 'фраза. Конец.';
    const splitOffsets = computePagedHighlightBaseOffsets(splitDoc, [splitPage0, splitPage1]);
    assert.deepEqual(splitOffsets, [0, 33]);

    const splitOnPage0 = selectHighlightMatch(splitPage0, 'важная фраза', {
        textOffset: 26,
        length: 'важная фраза'.length,
        paged: true,
        baseOffset: splitOffsets[0],
    });
    assert.deepEqual(splitOnPage0, {start: 26, end: splitPage0.length}, 'Must highlight split tail at 26, never jump back to 7');

    const splitOnPage1 = selectHighlightMatch(splitPage1, 'важная фраза', {
        textOffset: 26,
        length: 'важная фраза'.length,
        paged: true,
        baseOffset: splitOffsets[1],
    });
    assert.deepEqual(splitOnPage1, {start: 0, end: 'фраза'.length}, 'Must highlight continuation head on page 1');

    // 5. Regression: short repeated word right at page boundary must NOT cause an extra/wrong highlight
    const shortPage0 = 'да д';
    const shortPage1 = 'а конец';
    assert.deepEqual(
        selectHighlightMatch(shortPage0, 'да', {textOffset: 3, length: 2, paged: true, baseOffset: 0}),
        {start: 3, end: 4},
        'Split short repeat must highlight tail at offset 3, not the earlier "да" at offset 0',
    );
    assert.deepEqual(
        selectHighlightMatch(shortPage1, 'да', {textOffset: 3, length: 2, paged: true, baseOffset: 4}),
        {start: 0, end: 1},
    );

    const adjPage0 = 'текст да';
    const adjPage1 = 'да текст';
    assert.deepEqual(
        selectHighlightMatch(adjPage0, 'да', {textOffset: 6, length: 2, paged: true, baseOffset: 0}),
        {start: 6, end: 8},
    );
    assert.equal(
        selectHighlightMatch(adjPage1, 'да', {textOffset: 6, length: 2, paged: true, baseOffset: 9}),
        null,
        'Adjacent short repeat on next page must not be highlighted',
    );

    // 6. Regression: long 799-char selection whose saved excerpt is truncated to 600 chars
    const longPrefix = 'Начало главы перед длинной цитатой. ';
    const longBody = Array.from({length: 40}, (_, idx) => `Слово${String(idx).padStart(2, '0')} длинный текст`).join(' ');
    const longQuote = longBody.slice(0, 799);
    assert.equal(longQuote.length, 799);
    const truncatedExcerpt = longQuote.slice(0, 600);
    const longSuffix = ' Финальное предложение после выделения.';
    const longDoc = `${longPrefix}${longQuote}${longSuffix}`;
    const longOffset = longPrefix.length;

    // 6a. Scroll mode must highlight the full 799-char span, not 599/600 chars
    const longScroll = selectHighlightMatch(longDoc, truncatedExcerpt, {
        textOffset: longOffset,
        length: 799,
        paged: false,
        baseOffset: 0,
    });
    assert.deepEqual(longScroll, {start: longOffset, end: longOffset + 799});

    // 6b. Paged mode split across 2 pages before char 600 (both with and without documentText)
    const splitAt350 = longOffset + 350;
    const longPageA0 = longDoc.slice(0, splitAt350).trimEnd();
    const longPageA1 = longDoc.slice(splitAt350).trimStart();
    const longOffsetsA = computePagedHighlightBaseOffsets(longDoc, [longPageA0, longPageA1]);
    for (const docOpt of [longDoc, '']) {
        const hitA0 = selectHighlightMatch(longPageA0, truncatedExcerpt, {
            textOffset: longOffset, length: 799, paged: true, baseOffset: longOffsetsA[0], documentText: docOpt,
        });
        assert.deepEqual(hitA0, {start: longOffset, end: longPageA0.length});
        const hitA1 = selectHighlightMatch(longPageA1, truncatedExcerpt, {
            textOffset: longOffset, length: 799, paged: true, baseOffset: longOffsetsA[1], documentText: docOpt,
        });
        assert.deepEqual(hitA1, {start: 0, end: longOffset + 799 - longOffsetsA[1]});
    }

    // 6c. Paged mode split across 2 pages AFTER char 600 (tail past truncated excerpt)
    const splitAt650 = longOffset + 650;
    const longPageB0 = longDoc.slice(0, splitAt650).trimEnd();
    const longPageB1 = longDoc.slice(splitAt650).trimStart();
    const longOffsetsB = computePagedHighlightBaseOffsets(longDoc, [longPageB0, longPageB1]);
    for (const docOpt of [longDoc, '']) {
        const hitB0 = selectHighlightMatch(longPageB0, truncatedExcerpt, {
            textOffset: longOffset, length: 799, paged: true, baseOffset: longOffsetsB[0], documentText: docOpt,
        });
        assert.deepEqual(hitB0, {start: longOffset, end: longPageB0.length});
        const hitB1 = selectHighlightMatch(longPageB1, truncatedExcerpt, {
            textOffset: longOffset, length: 799, paged: true, baseOffset: longOffsetsB[1], documentText: docOpt,
        });
        assert.deepEqual(hitB1, {start: 0, end: longOffset + 799 - longOffsetsB[1]});
    }
}

module.exports = [testLibraryHomeCachesExpensiveShelvesAndRefreshesReadingIndependently, testLibraryHomeCoalescesConcurrentRefreshes,
    testLibraryHomeClearsPrivateDataAndRejectsLateProfileResponses, testLibraryHomeProtectsProfileSwitchBeforeNewConfigArrives,
    testLibraryHomeFallbackDoesNotOpenLoginAndKeepsHistoryWhenListsFail, testLibraryHomeRetainsCachedShelvesOnFailureAndAllowsRetry,
    testLibraryHomeShowsSignInForExpiredHistoryAndRecoversWithNewSession, testLibraryHomeRejectsLateLoginFailureAndClearsProtectedShelves,
    testLibraryHomeRejectsLateShelvesAfterOptionsChange, testLibraryHomeDisabledDiscoveryAndProtectedProfileAvoidRequests,
    testLibraryHomePinsIgnoreOutdatedRepliesAndClearOnProfileChange,
    testLibraryBooksUseStructuredProgressStableIdsAndRealAvailability,
    testLibrarySearchPreservesMatchingModesAndNeverSearchesBlankWildcards, testOverviewSearchUsesEffectiveCatalogLanguageScope,
    testLibraryDialogsSupportLazyInitialOpening,
    testLibraryPaginationHandlesLargeCatalogsWithoutUnboundedButtons, testLibraryBookActionsHideUnsupportedReadingAndUnknownSize,
    testUiThemesContrastModesAndReaderPreferences, testQuoteExportFormats, testReaderHighlightsDisambiguateRepeatedPhrasesAndPages];
