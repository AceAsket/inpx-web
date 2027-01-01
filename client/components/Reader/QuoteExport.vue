<template>
    <div v-if="count" class="quote-export" :class="{'quote-export--panel': !menu}">
        <q-item clickable :role="menu ? 'menuitem' : 'button'" aria-label="Экспорт цитат"
            :aria-expanded="expanded" data-testid="reader-quote-export" @click="toggle">
            <q-item-section avatar><q-icon name="la la-file-download" /></q-item-section>
            <q-item-section>Экспорт цитат</q-item-section>
            <q-item-section side>{{ count }}</q-item-section>
            <q-item-section side><q-icon :name="expanded ? 'la la-angle-up' : 'la la-angle-down'" size="14px" /></q-item-section>
        </q-item>
        <div v-if="expanded" role="group" aria-label="Формат файла">
            <q-item v-for="format in quoteFormats" :key="format.id" clickable :role="menu ? 'menuitem' : 'button'"
                :data-testid="'quote-export-' + format.id" @click="save(format.id)">
                <q-item-section>{{ format.label }}</q-item-section>
                <q-item-section side>{{ hints[format.id] }}</q-item-section>
            </q-item>
            <div v-if="failed" role="alert">Не удалось скачать цитаты. Попробуйте ещё раз.</div>
        </div>
    </div>
</template>

<script setup>
import {computed, ref} from 'vue';
import {downloadExport, hasQuote, quoteFile, quoteFormats} from './readerBookmarksExport';

const props = defineProps({
    book: {type: Object, required: true},
    bookmarks: {type: Array, required: true},
    contents: Array,
    menu: Boolean,
});
const emit = defineEmits(['downloaded']);
const count = computed(() => props.bookmarks.filter(hasQuote).length);
const hints = {csv: 'Таблица', md: 'Obsidian', txt: 'Текст'};
const expanded = ref(false);
const failed = ref(false);

function toggle() {
    expanded.value = !expanded.value;
    failed.value = false;
}

function save(format) {
    const {title, author, series, serno} = props.book;
    try {
        const file = quoteFile({
            title, author, series: series && serno ? `${series} #${serno}` : series,
            bookmarks: props.bookmarks, contents: props.contents,
        }, format);
        failed.value = !downloadExport(file);
    } catch {
        failed.value = true;
    }
    if (!failed.value) {
        expanded.value = false;
        emit('downloaded');
    }
}
</script>

<style scoped>
.quote-export--panel {margin: 8px 0 12px; border: 1px solid var(--reader-border, var(--rule)); border-radius: 10px; overflow: hidden;}
.quote-export--panel .q-item {min-height: 42px; padding: 8px 12px; font-size: 14px;}
.quote-export--panel .q-item__section--avatar {min-width: 32px; padding-right: 8px;}
.quote-export--panel .q-item__section--side {color: inherit;}
.quote-export [role=group] .q-item {padding-left: 32px;}
.quote-export [role=group] .q-item__section--side {font-size: 12px; opacity: .8;}
.quote-export [role=alert] {padding: 8px 12px; font-size: 13px;}
</style>
