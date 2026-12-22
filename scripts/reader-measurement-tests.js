const assert = require('assert');
const fs = require('fs-extra');
const path = require('path');

async function testReaderMeasuresCanonicalPageAcrossFullscreenTransitions() {
    const source = await fs.readFile(path.resolve(__dirname, '../client/components/Reader/Reader.vue'), 'utf8');
    const method = (start, end) => {
        const first = source.indexOf(start), last = source.indexOf(end, first);
        assert.ok(first >= 0 && last > first);
        return source.slice(first, last);
    };
    const methods = method('    getPagedStageRect() {', '    async waitForReaderFontsReady(') +
        method('    getPagedMeasureAvailableHeight(measureHost) {', '    get pagedContentSafetyInset() {') +
        method('    getFastPagedLineBudget(measureHost = null) {', '    getFastPagedColumnWidth() {');
    let stageHeight = 180;
    const host = {style: {}, clientWidth: 608};
    const html = {
        get clientHeight() { return Math.max(0, parseFloat(host.style.height || '180') - 42); },
        getBoundingClientRect() { return {height: this.clientHeight}; },
    };
    host.querySelector = () => html;
    host.getBoundingClientRect = () => ({height: parseFloat(host.style.height || '180')});
    Object.defineProperty(host, 'clientHeight', {get: () => parseFloat(host.style.height || '180')});
    const Reader = new Function('window', `return class {${methods}}`)({
        getComputedStyle: node => node === host ? {paddingTop: '18', paddingBottom: '22'} : {paddingTop: '0', paddingBottom: '0'},
    });
    const reader = new Reader();
    reader.$refs = {pageMeasure: host, pageStage: {getBoundingClientRect: () => ({width: 1244, height: stageHeight})}};
    reader.activePreferences = {fontSize: 18, lineHeight: 1.7};
    reader.isCompactLayout = false;
    reader.pageMeasureFrameWidth = 608;
    reader.currentDynamicBottomClipCompensation = 0;
    reader.readerDebug = {};
    for (const [canonical, previous] of [[520, 180], [1500, 520], [520, 1500]]) {
        reader.pageMinHeight = canonical;
        stageHeight = previous;
        assert.strictEqual(reader.getPagedMeasureAvailableHeight(host), canonical - 42,
            'Pagination must use the new page height even before Vue updates the visible stage');
        assert.strictEqual(host.style.height, `${canonical}px`);
        assert.strictEqual(host.style.minHeight, `${canonical}px`);
        assert.strictEqual(reader.getFastPagedLineBudget(host), Math.max(2, Math.floor((canonical - 42) / 31 - 0.35)));
        assert.strictEqual(host.style.width, '608px', 'Dual spread measurement keeps one column width');
    }
    reader.isCompactLayout = true;
    reader.pageMinHeight = 600;
    reader.currentDynamicBottomClipCompensation = 20;
    assert.strictEqual(reader.getPagedMeasureAvailableHeight(host), 538, 'Mobile bottom clipping compensation remains in effect');
}

async function testPagedFootnoteOpensAtItsStartAfterCompaction() {
    const source = await fs.readFile(path.resolve(__dirname, '../client/components/Reader/Reader.vue'), 'utf8');
    const start = source.indexOf('    findPagedPageIndexByAnchor(');
    const end = source.indexOf('    findPagedPageIndexByTextSnippet(', start);
    assert.ok(start >= 0 && end > start);
    const Reader = new Function(`return class {${source.slice(start, end)}}`)();
    const reader = new Reader();
    const noteId = 'note&216';
    reader.readerPageFootnotes = new Map([[noteId, 'Footnote']]);
    reader.pagedPages = [
        {sectionId: 'previous', html: '<h3 data-reader-note-anchor="note%26216">216</h3><p>Opening</p>'},
        {sectionId: noteId, anchorIds: [noteId], html: '<p>Continuation</p>'},
    ];

    assert.strictEqual(reader.findPagedPageIndexByAnchor(noteId), 0);
    assert.strictEqual(reader.findPagedPageIndexByAnchor('previous'), 0);
}

async function testCompactionKeepsTheNextSectionAfterAnAbsorbedPage() {
    const source = await fs.readFile(path.resolve(__dirname, '../client/components/Reader/Reader.vue'), 'utf8');
    const start = source.indexOf('    compactMobilePair(');
    const end = source.indexOf('    collectPagedAnchorIdsFromUnits(', start);
    assert.ok(start >= 0 && end > start);
    const Reader = new Function('return class {' + source.slice(start, end) + '}')();
    const reader = Object.assign(new Reader(), {
        isCompactLayout:true, isPagedMode:true,
        extractPagedContentUnits: html => [html],
        wrapPagedMeasureHtml: units => units.join(''),
        doesPagedMeasureOverflow: (_, html) => html.innerHTML.length > 2,
        splitUnitToFitCurrentPage: () => [],
        isBlankPagedPageUnits: units => !units.length,
        createPagedPage: (units, sectionId) => ({sectionId,html:units.join('')}),
    });
    const pages = ['a','b','c','d'].map(html => ({html, sectionId:html}));
    assert.deepEqual(reader.compactMobilePagedPages(pages, {}, {}), [
        {sectionId:'a', html:'ab'}, {sectionId:'c', html:'cd'},
    ]);
    // An unchanged boundary was already measured by the splitter. A changed
    // first unit (e.g. split on the following page) must still be measured.
    const tail = {units:['a'], rejected:'bb'};
    const measure = {innerHTML:''};
    reader.compactMobilePair(tail, {units:['bb']}, {}, measure);
    assert.strictEqual(measure.innerHTML, '');
    reader.compactMobilePair(tail, {units:['b']}, {}, measure);
    assert.deepEqual(tail.units, ['a','b']);
}

async function testCompactParagraphSplitReusesOnlyPlainMeasurements() {
    const source = await fs.readFile(path.resolve(__dirname, '../client/components/Reader/Reader.vue'), 'utf8');
    const start = source.indexOf('    splitOversizedTextElement(');
    const end = source.indexOf('    wrapSplitTextChunks(', start);
    assert.ok(start >= 0 && end > start);
    const Reader = new Function('Node', 'return class {' + source.slice(start, end) + '}')({ELEMENT_NODE:1});
    const root = {
        nodeType:1, tagName:'P', textContent:'one two three four five six',
        cloneNode: () => ({get outerHTML() { return '<p>' + this.textContent + '</p>'; }}),
    };
    for (const notes of [false, true]) {
        let writes = 0, probes = 0, capacity = 3;
        const paragraph = root.cloneNode();
        const html = {
            set innerHTML(value) {
                if (!value) return;
                writes++;
                paragraph.textContent = value.slice(3, -4);
            },
            querySelector: selector => selector === '.reader-page-layout' ? notes
                : {lastElementChild:{previousElementSibling:paragraph}},
        };
        const reader = Object.assign(new Reader(), {
            isCompactLayout:true, $refs:{pageMeasure:{querySelector:() => html}},
            getPagedMeasureAvailableHeight: () => 600,
            wrapPagedMeasureHtml: parts => parts.at(-1),
            doesPagedMeasureOverflow() {
                probes++;
                return paragraph.textContent.split(' ').length > capacity;
            },
            wrapSplitTextChunks: (_, unit, chunks) => chunks,
        });
        const split = () => reader.splitOversizedTextElement(root, {}, {baseHtml:['previous'], allowOverflowFallback:false});
        assert.deepEqual(split(), ['one two three', 'four five six']);
        assert.ok(probes > 1);
        assert.strictEqual(writes, notes ? probes : 1);
        capacity = probes = 0;
        assert.deepEqual(split(), []);
        assert.strictEqual(probes, 1);
    }
}

module.exports = [testCompactionKeepsTheNextSectionAfterAnAbsorbedPage, testReaderMeasuresCanonicalPageAcrossFullscreenTransitions,
    testPagedFootnoteOpensAtItsStartAfterCompaction, testCompactParagraphSplitReusesOnlyPlainMeasurements];
