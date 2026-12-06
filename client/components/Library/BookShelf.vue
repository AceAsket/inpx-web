<template>
    <section class="book-shelf" :class="{'book-shelf--eink': isEink}" :aria-labelledby="headingId">
        <div class="book-shelf__heading">
            <h2 :id="headingId">{{ title }}</h2>
            <div v-if="$slots.action" class="book-shelf__link"><slot name="action" /></div>
            <div v-if="canBack || canForward" class="book-shelf__actions">
                <button type="button" :aria-label="`Предыдущие книги: ${title}`" :disabled="!canBack" @click="scroll(-1)"><q-icon name="la la-angle-left" size="20px" /></button>
                <button type="button" :aria-label="`Следующие книги: ${title}`" :disabled="!canForward" @click="scroll(1)"><q-icon name="la la-angle-right" size="20px" /></button>
            </div>
        </div>
        <div v-if="books.length" ref="strip" class="book-shelf__strip" tabindex="0" :aria-label="title" @scroll.passive="measure" @keydown.left.prevent="scroll(-1)" @keydown.right.prevent="scroll(1)">
            <BookTile v-for="book in books" :key="bookUid(book) || book.discoveryUrl || book.title" :book="book" />
        </div>
        <p v-else class="book-shelf__empty">На полке пока нет книг</p>
    </section>
</template>

<script setup>
import {computed, inject, ref, onBeforeUnmount, watch} from 'vue';
import BookTile from './BookTile.vue';
import {libraryContextKey} from './libraryContext';
import {bookUid, overviewShelfColumns} from './libraryModel';

const props = defineProps({title: {type: String, required: true}, books: {type: Array, required: true}, headingId: {type: String, required: true}});
const library = inject(libraryContextKey, null);
const uiDensity = computed(() => library?.settings?.value?.uiDensity || 'normal');
const isEink = computed(() => library?.settings?.value?.uiTheme === 'eink');
const strip = ref(null), canBack = ref(false), canForward = ref(false);
let observer;
function measure() {
    const node = strip.value;
    if (!node) {canBack.value = false; canForward.value = false; return;}
    canBack.value = node.scrollLeft > 2;
    canForward.value = node.scrollLeft + node.clientWidth < node.scrollWidth - 2;
}
function measureLayout() {
    const node = strip.value;
    const width = (node?.clientWidth || 0) - 8;
    if (width > 0) {
        const density = uiDensity.value;
        const gap = density === 'compact' ? 14 : density === 'large' ? 24 : 20;
        const targetWidth = density === 'compact' ? 150 : density === 'large' ? 225 : 185;
        const baseColumns = overviewShelfColumns(width);
        const maxColumns = density === 'compact'
            ? baseColumns + 1
            : density === 'large'
                ? Math.max(2, baseColumns - 1)
                : baseColumns;
        const minimum = Math.ceil((width + gap) / targetWidth);
        const columns = Math.min(maxColumns, Math.max(minimum, props.books.length));
        node.style.setProperty('--shelf-tile-width', `${(width - gap * (columns - 1)) / columns}px`);
    }
    measure();
}
function scroll(direction) {
    strip.value?.scrollBy({left: direction * Math.max(150, strip.value.clientWidth * .8),
        behavior: (isEink.value || window.matchMedia('(prefers-reduced-motion: reduce)').matches) ? 'instant' : 'smooth'});
}
watch(strip, node => {
    observer?.disconnect();
    if (node) {observer = new ResizeObserver(measureLayout); observer.observe(node);}
    measureLayout();
}, {flush: 'post'});
watch([() => props.books, uiDensity], measureLayout, {flush: 'post'});
onBeforeUnmount(() => observer?.disconnect());
</script>

<style scoped>
.book-shelf {min-width: 0; margin: 26px 0 0;}
.book-shelf__heading {display: flex; align-items: center; gap: 12px; margin-bottom: 14px; min-height: 30px;}
h2 {font-size: 19px; line-height: 1.4; letter-spacing: -.02em; font-weight: 550; margin: 0;}
.book-shelf__link {flex-shrink: 0;}
.book-shelf__empty {margin: 0; color: var(--app-muted); font-size: 14px;}
.book-shelf__actions {display: flex; align-items: center; gap: 5px; flex-shrink: 0; margin-left: auto;}
button {background: transparent; color: var(--app-muted); border: 1px solid var(--app-border); width: 30px; height: 30px; border-radius: 50%; cursor: pointer;}
button:disabled {opacity: .3; cursor: default;}
button:focus-visible, .book-shelf__strip:focus-visible {outline: 2px solid var(--app-primary); outline-offset: 3px;}
.book-shelf__strip {display: grid; grid-auto-columns: var(--shelf-tile-width, 130px); grid-auto-flow: column; gap: 20px; overflow-x: auto; scroll-snap-type: x proximity; scrollbar-width: none; padding: 4px 4px 8px; margin: -4px; overscroll-behavior-x: contain;}
.book-shelf__strip::-webkit-scrollbar {display: none;}
.book-shelf__strip > * {scroll-snap-align: start;}
.book-shelf__strip :deep(.book-tile__details) {right: -4px;}
@media (max-width: 599px) {.book-shelf__strip {grid-auto-columns: 112px; gap: 20px;} h2 {font-size: 18px;} .book-shelf:not(.book-shelf--eink) .book-shelf__actions > button {display: none;}}
</style>
