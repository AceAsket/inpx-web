<template>
    <aside v-if="dismissed !== warningKey" class="storage-warning" aria-label="Риск потери данных">
        <q-icon class="storage-warning__icon" name="la la-exclamation-triangle" size="20px" aria-hidden="true" />
        <div class="storage-warning__copy">
            <strong>Риск потери профилей и настроек</strong>
            <div class="storage-warning__path"><code>{{ warning.path }}</code> · {{ warning.filesystem }}</div>
            <div>{{ warning.reason }}</div>
            <div>Перед переносом данных скачайте полный бэкап в «Настройки → Резервная копия».</div>
        </div>
        <q-btn flat round dense icon="la la-times" aria-label="Закрыть предупреждение о хранилище" @click="dismiss" />
    </aside>
</template>

<script>
import {computed, ref} from 'vue';

const storageKey = 'inpx-dismissed-storage-warning';
const dismissed = ref('');
try {
    dismissed.value = sessionStorage.getItem(storageKey) || '';
} catch {
    // The warning can still be dismissed when browser storage is disabled.
}
</script>

<script setup>
const props = defineProps({warning: {type: Object, required: true}});
const warningKey = computed(() => JSON.stringify([
    window.location.pathname, props.warning.path, props.warning.filesystem, props.warning.reason,
]));

function dismiss() {
    dismissed.value = warningKey.value;
    try {
        sessionStorage.setItem(storageKey, dismissed.value);
    } catch {
        // Keep the dismissal for the current page.
    }
}
</script>

<style scoped>
.storage-warning {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    margin-bottom: 12px;
    padding: 10px 12px;
    border-inline-start: 3px solid var(--q-warning);
    border-radius: 8px;
    background: var(--app-surface);
    background: color-mix(in srgb, var(--q-warning) 12%, var(--app-surface));
    color: var(--app-text);
    font-size: 13px;
    line-height: 1.45;
}
.storage-warning__icon { flex: 0 0 auto; }
.storage-warning__copy { flex: 1; min-width: 0; }
.storage-warning__path { overflow-wrap: anywhere; }
</style>
