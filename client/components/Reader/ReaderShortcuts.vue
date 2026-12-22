<template>
    <section class="reader-keys">
        <h3 class="text-subtitle1 text-weight-bold q-my-sm">Горячие клавиши</h3>
        <p>Выберите поле и нажмите букву или цифру. Раскладка не важна. Backspace снимает назначение. Стрелки, пробел и Ctrl+F сохраняют свои функции.</p>
        <label v-for="(label, name) in actions" :key="name">
            {{ label }}
            <input :value="keyLabel(keys[name])" readonly :aria-label="label" @keydown="capture(name, $event)" />
        </label>
        <p v-if="error" role="alert">{{ error }}</p>
        <q-btn flat dense no-caps label="Вернуть стандартные" @click="save({...defaults})" />
        <p>Изменения сохраняются в этом браузере для текущего профиля.</p>
    </section>
</template>
<script setup>
import {ref} from 'vue';
import {actions,defaults,read,bind,storageKey,label as keyLabel,supported} from './readerKeys';
const props = defineProps({user:{type:String,default:''}});
const keys = ref(read(props.user)), error = ref('');
function save(next) {
    try {
        localStorage.setItem(storageKey(props.user),JSON.stringify(next));
        keys.value = next;
        error.value = '';
    } catch { error.value = 'Браузер не разрешил сохранить настройки'; }
}
function capture(action, event) {
    if (event.key === 'Tab' || event.key === 'Escape') return;
    event.stopPropagation();
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    const reset = ['Backspace','Delete'].includes(event.key);
    if (!reset && !supported(event)) { error.value = 'Используйте букву или цифру без модификаторов'; return; }
    try { save(bind(keys.value, action, reset ? '' : event.code)); }
    catch (e) { error.value = e.message; }
}
</script>
<style scoped>
.reader-keys { border-top:1px solid #8886; margin-top:1rem; font-size:14px; }
.reader-keys label { display:flex; align-items:center; justify-content:space-between; padding:.25rem 0; gap:.5rem; }
.reader-keys input { width:4rem; border:1px solid #8889; border-radius:6px; padding:.3rem; text-align:center; background:transparent; color:inherit; }
.reader-keys input:focus { outline:2px solid currentColor; }
</style>
