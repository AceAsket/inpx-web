<template>
    <div>
        <a ref="download" style="display: none;"></a>

        <LoadingMessage :message="loadingMessage" z-index="2" />
        <LoadingMessage :message="loadingMessage2" z-index="1" />

        <div class="rating-toolbar q-mx-md q-mb-sm">
            <div class="rating-toolbar-label">
                Топы по оценкам
            </div>
            <q-chip
                v-for="item in ratingFilterOptions"
                :key="item.value"
                class="rating-chip"
                clickable
                :outline="activeRatingFilter !== item.value"
                :color="activeRatingFilter === item.value ? 'primary' : 'grey-7'"
                :text-color="activeRatingFilter === item.value ? 'white' : 'grey-9'"
                @click="applyRatingFilter(item.value)"
            >
                {{ item.label }}
            </q-chip>
            <q-chip
                v-if="activeRatingFilter"
                class="rating-chip rating-chip-reset"
                clickable
                outline
                color="grey-7"
                text-color="grey-9"
                @click="clearRatingFilter"
            >
                Сброс
            </q-chip>
        </div>

        <div class="bulk-read-toolbar q-mx-md q-mb-sm">
            <q-btn
                flat
                dense
                no-caps
                :icon="selectionMode ? 'la la-times' : 'la la-check-square'"
                @click="toggleSelectionMode"
            >
                {{ selectionMode ? 'Закрыть выбор' : 'Выбрать книги' }}
            </q-btn>
            <template v-if="selectionMode">
                <q-btn outline dense no-caps icon="la la-download" label="Скачать ZIP" :disable="!selectedBookCount || batchBusy" :loading="batchBusy" @click="downloadSelected" />
                <q-btn flat dense no-caps icon="la la-check-double" @click="selectVisibleBooks">
                    Выбрать видимые
                </q-btn>
                <q-btn flat dense no-caps icon="la la-eraser" @click="clearSelection">
                    Снять выбор
                </q-btn>
                <q-btn color="primary" dense no-caps icon="la la-check-circle" :disable="!selectedBookCount" @click="markSelectedRead(true)">
                    Отметить прочитанными ({{ selectedBookCount }})
                </q-btn>
                <q-btn outline color="primary" dense no-caps icon="la la-undo" :disable="!selectedBookCount" @click="markSelectedRead(false)">
                    Снять отметку
                </q-btn>
            </template>
        </div>

        <div class="books-grid q-mx-md" :class="{'books-grid--list': bookCardListMode}">
            <BookView
                v-for="item in tableData"
                :key="item.key"
                :book="item.book"
                :genre-map="genreMap"
                :selectable="selectionMode"
                :selected="isSelectedBook(item.book)"
                @book-event="bookEvent"
            />
        </div>

        <div v-if="!refreshing && (!tableData.length || error)" class="row items-center q-ml-md" style="font-size: 120%">
            <q-icon name="la la-meh" class="q-mr-xs" size="28px" />
            {{ (error ? error : 'Список книг пуст') }}
        </div>
    </div>
</template>

<script>
//-----------------------------------------------------------------------------
import vueComponent from '../../vueComponent.js';
import { reactive } from 'vue';

import BaseList from '../BaseList';


class AllBooksList extends BaseList {
    selectionMode = false;
    selectedBookUids = [];
    batchBusy = false;

    async downloadSelected() {
        this.batchBusy = true;
        try { await this.api.downloadBatch({bookUids: this.selectedBookUids.slice()}); }
        catch (error) { this.$root.stdDialog.alert(error.message, 'Ошибка'); }
        finally { this.batchBusy = false; }
    }

    get foundCountMessage() {
        const count = this.list.totalFound;
        const mod10 = count % 10;
        const mod100 = count % 100;

        let noun = 'книг';
        if (mod10 === 1 && mod100 !== 11)
            noun = 'книга';
        else if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14))
            noun = 'книги';

        return `${count} ${noun}`;
    }

    get selectedBookCount() {
        return this.selectedBookUids.length;
    }

    toggleSelectionMode() {
        this.selectionMode = !this.selectionMode;
        if (!this.selectionMode)
            this.clearSelection();
    }

    isSelectedBook(book = {}) {
        return this.selectedBookUids.includes(this.getBookUid(book));
    }

    setBookSelected(book = {}, selected = true) {
        const bookUid = this.getBookUid(book);
        if (!bookUid)
            return;

        const set = new Set(this.selectedBookUids);
        if (selected)
            set.add(bookUid);
        else
            set.delete(bookUid);
        this.selectedBookUids = Array.from(set);
    }

    selectVisibleBooks() {
        const set = new Set(this.selectedBookUids);
        for (const item of this.tableData) {
            const bookUid = this.getBookUid(item.book);
            if (bookUid)
                set.add(bookUid);
        }
        this.selectedBookUids = Array.from(set);
    }

    clearSelection() {
        this.selectedBookUids = [];
    }

    async markSelectedRead(read = true) {
        const bookUids = this.selectedBookUids.slice();
        if (!bookUids.length)
            return;

        await this.markBooksRead(bookUids, read);
        this.clearSelection();
    }

    bookEvent(event) {
        if (event.action === 'selectionChange') {
            this.setBookSelected(event.book, event.selected);
            return;
        }

        super.bookEvent(event);
    }

    getQuery() {
        const query = super.getQuery();
        if (this.config.librarySources?.length > 1)
            query.includeSourceCounts = true;
        return query;
    }

    async updateTableData() {
        this.list.sourceCounts = this.searchResult.sourceCounts || null;
        let result = [];

        const books = this.searchResult.found;
        if (!books)
            return;

        let num = 0;
        for (const book of books) {
            const item = reactive({
                key: book._uid || `${book.id}-${num}`,
                num: num++,
                book,
            });

            result.push(item);
        }

        this.tableData = result;
    }

    async refresh() {
        await this.refreshSearch('books', 'Поиск книг...');
    }
}

export default vueComponent(AllBooksList);
//-----------------------------------------------------------------------------
</script>

<style scoped>
.rating-toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
}

.rating-toolbar-label {
    color: var(--app-muted);
    font-size: 13px;
    font-weight: 700;
}

.rating-chip {
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-height: 38px;
    height: 38px;
    padding: 0 10px;
    border-radius: 999px;
    font-weight: 700;
    line-height: 1;
    vertical-align: middle;
    box-shadow: 0 4px 14px rgba(23, 32, 38, 0.08);
    transition: transform 0.16s ease, box-shadow 0.16s ease, opacity 0.16s ease;
}

.rating-chip:hover {
    transform: translateY(-1px);
    box-shadow: 0 8px 18px rgba(23, 32, 38, 0.12);
}

.rating-chip:active {
    transform: translateY(0);
}

.rating-chip-reset {
    background: rgba(23, 32, 38, 0.04);
}

.bulk-read-toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
}

.books-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
    gap: 18px;
    align-items: stretch;
    grid-auto-rows: 1fr;
}

.books-grid--list {
    grid-template-columns: 1fr;
    gap: 8px;
    grid-auto-rows: auto;
}

@media (max-width: 760px) {
    .books-grid {
        grid-template-columns: 1fr;
        gap: 12px;
    }
}
</style>
