<template>
    <Dialog ref="dialog" v-model="dialogVisible" variant="profiles">
        <template #header>
            <div class="row items-center full-width dialog-header">
                <div style="font-size: 110%">
                    {{ showCreateProfileForm ? uiText.showCreateForm : uiText.dialogTitle }}
                </div>
            </div>
        </template>

        <div class="dialog-box profiles-dialog profiles-dialog--new">
            <StorageWarningBanner v-if="config.profileAuthorized && config.currentUserProfile?.isAdmin && config.adminLaunch?.dataStorageWarning"
                :warning="config.adminLaunch.dataStorageWarning" />
            <template v-if="canManageProfiles && showCreateProfileForm">
                <p class="profile-form-intro">У каждого профиля свои книги, прогресс и настройки. Логин и пароль нужны для входа с другого устройства.</p>
                <form class="profile-grid create-grid" @submit.prevent="createProfile">
                    <q-input v-model="newProfile.name" autofocus outlined dense clearable :label="uiText.profileName" class="profile-name-field" />
                    <q-input v-model="newProfile.login" autocomplete="section-new-profile username" autocapitalize="none" spellcheck="false" outlined dense clearable :label="uiText.login" />
                    <q-input
                        v-model="newProfile.password"
                        outlined
                        dense
                        clearable
                        :type="newProfilePasswordVisible ? 'text' : 'password'"
                        autocomplete="section-new-profile new-password"
                        :label="uiText.password"
                    >
                        <template #append>
                            <q-btn flat round dense
                                :icon="newProfilePasswordVisible ? 'la la-eye-slash' : 'la la-eye'"
                                :aria-label="newProfilePasswordVisible ? 'Скрыть пароль' : 'Показать пароль'"
                                @click="newProfilePasswordVisible = !newProfilePasswordVisible"
                            />
                        </template>
                    </q-input>
                    <details class="profile-create-extra">
                        <summary><span>Отправка книг и OPDS<small>Необязательные параметры</small></span><q-icon name="la la-angle-down" size="18px" aria-hidden="true" /></summary>
                        <div class="profile-grid">
                            <q-input v-model="newProfile.emailTo" outlined dense clearable :label="uiText.emailTo" />
                            <q-input v-model="newProfile.telegramChatId" outlined dense clearable label="Личный Telegram chat id" hint="Этот личный чат получает книги и доступ к Telegram-боту профиля." />
                            <q-toggle class="profile-toggle" v-model="newProfile.opdsEnabled" :label="uiText.showProfileInOpds" />
                            <q-toggle class="profile-toggle" v-model="newProfile.opdsAuthEnabled" :disable="!newProfile.opdsEnabled || !newProfile.login || !newProfile.password" :label="uiText.requireOpdsAuth" />
                        </div>
                    </details>
                    <details v-if="canManageGenreFilters" class="profile-create-genre" @toggle="onCreateGenreDetailsToggle">
                        <summary>
                            <span>Ограничение жанров<small>{{ genreFilterSummary(newProfile.genreFilter) }}</small></span>
                            <q-icon name="la la-angle-down" size="18px" aria-hidden="true" />
                        </summary>
                        <div class="profile-create-genre__body">
                            <ProfileGenreFilterEditor
                                v-model="newProfile.genreFilter"
                                :genre-tree="genreTree"
                                :custom-presets="customGenrePresets"
                                :busy="creatingProfile || genrePresetBusy"
                                :loading-genres="genreTreeLoading"
                                @save-preset="saveGenrePreset"
                                @delete-preset="deleteGenrePreset"
                            />
                        </div>
                    </details>
                    <button type="submit" hidden aria-hidden="true" tabindex="-1"></button>
                </form>
            </template>

            <template v-if="!showCreateProfileForm">
            <div v-if="!canManageProfiles" class="admin-note">
                {{ uiText.adminOnly }}
            </div>
            <div v-if="canManageOtpPolicy && config.profileAuthPolicy" class="profile-auth-policy">
                <div>
                    <strong>Безопасность входа</strong>
                    <p v-if="config.profileAuthPolicy.otpRequired">OTP обязателен для всех профилей.</p>
                    <p v-if="config.profileAuthPolicy.trustedBrowsersEnabled">
                        Доверие к браузерам действует <span class="text-no-wrap">{{ config.profileAuthPolicy.trustedBrowserDays }} дн.</span>
                    </p>
                    <p v-else>Доверие к браузерам отключено.</p>
                </div>
                <q-btn outline dense no-caps color="primary" label="Настроить" aria-label="Настроить безопасность входа" @click="openAuthPolicy" />
            </div>

            <div class="profiles-title">
                <span>{{ uiText.availableProfiles }}</span>
                <div v-if="canManageProfiles || !config.profileBoundId" class="profile-session-actions">
                    <q-btn
                        v-if="canManageProfiles" outline dense no-caps color="primary" icon="la la-user-plus"
                        :label="uiText.showCreateForm" @click="showCreateProfileForm = true"
                    />
                    <template v-if="!config.profileBoundId">
                        <q-btn
                            v-if="!canViewAllProfiles" flat dense no-caps color="primary" icon="la la-sign-in-alt"
                            :label="uiText.loginOtherProfile" :disable="!!api.profileLoginPromise" @click="loginOtherProfile"
                        />
                        <ProfileLogout />
                    </template>
                </div>
            </div>

            <div v-if="config.profileBoundId" class="admin-note">
                Профиль выбран по вашему входу через SSO. Для смены пользователя выйдите из SSO.
            </div>

            <div v-if="!profiles.length" class="state-box text-grey-7">
                {{ uiText.noProfiles }}
            </div>

            <div v-else class="profiles-box">
                <div v-for="item in displayProfiles" :key="item.id" class="profile-card" :class="{'profile-card--current': item.id === currentUserId}">
                    <div class="profile-head">
                        <div class="profile-name">
                            <span class="profile-avatar" aria-hidden="true">{{ (item.name || '?').slice(0, 1).toUpperCase() }}</span>
                            <strong>{{ item.name }}</strong>
                            <span v-if="item.id === currentUserId" class="current-badge">{{ uiText.current }}</span>
                            <span v-if="item.id === currentUserId && item.requiresLogin && !config.profileAuthorized" class="pending-badge">{{ uiText.loginNotCompleted }}</span>
                            <span v-if="item.isAdmin && item.name !== 'Администратор'" class="admin-badge">Администратор</span>
                            <span
                                v-if="profileGenreBadge(item)"
                                :class="profileGenreBadge(item).kind === 'child' ? 'child-badge' : 'restricted-badge'"
                            >{{ profileGenreBadge(item).label }}</span>
                            <span v-if="item.blocked" class="pending-badge" role="status">Заблокирован</span>
                            <template v-else>
                                <span v-if="item.requiresLogin && !item.isAdmin" class="lock-badge"><q-icon name="la la-lock" size="14px" /> Пароль</span>
                                <span v-if="item.otpRequired" class="lock-badge">{{ item.otpEnabled ? 'OTP обязателен' : 'Требуется настройка OTP' }}</span>
                            </template>
                        </div>
                        <div class="profile-actions">
                            <q-btn v-if="item.id !== currentUserId && !item.blocked" :disable="!!config.profileBoundId && item.id !== config.profileBoundId" outline dense no-caps color="primary" @click="selectProfile(item)">
                                {{ uiText.select }}
                            </q-btn>
                            <q-btn
                                v-if="canManageGenreFilters && !item.isAdmin"
                                flat dense round icon="la la-filter"
                                :color="profileGenreBadge(item) ? 'warning' : 'primary'"
                                :aria-label="`Ограничение жанров: ${item.name}`"
                                :title="`Ограничение жанров: ${item.name}`"
                                @click="openGenreFilterDialog(item)"
                            />
                            <q-btn
                                v-if="canManageProfiles && !item.isAdmin && !item.anonymousProfile"
                                flat dense round icon="la la-key" color="primary" :aria-label="`Сменить пароль: ${item.name}`" :title="`Сменить пароль: ${item.name}`"
                                @click="resetPassword(item)"
                            />
                            <q-btn v-if="canManageProfiles && config.clientApi?.features?.includes('adminProfileTotpReset') && item.id !== currentUserId && item.otpEnabled"
                                flat dense round icon="la la-shield-alt" color="negative" :aria-label="`Сбросить OTP: ${item.name}`" :title="`Сбросить OTP: ${item.name}`"
                                @click="openOtpAdmin(item, 'reset')" />
                            <q-btn v-if="canManageOtpPolicy && !config.profileAuthPolicy?.otpRequired && item.id !== currentUserId && item.requiresLogin && item.login && !item.anonymousProfile"
                                flat dense no-caps color="primary" :aria-label="`${otpPolicyLabel(item)}: ${item.name}`" :label="otpPolicyLabel(item)"
                                @click="openOtpAdmin(item, 'policy')" />
                            <q-btn v-if="canManageProfileBlocking && item.id !== currentUserId && !item.isAdmin && !item.anonymousProfile"
                                flat dense round :icon="item.blocked ? 'la la-unlock' : 'la la-ban'" :color="item.blocked ? 'primary' : 'negative'"
                                :aria-label="`${blockActionLabel(item)}: ${item.name}`" :title="blockActionLabel(item)"
                                :disable="!!profileBlockPendingId" :loading="profileBlockPendingId === item.id" @click="toggleProfileBlocked(item)" />
                            <q-btn
                                v-if="canManageProfiles && !item.isAdmin && !item.anonymousProfile"
                                flat dense round icon="la la-trash" color="negative" :aria-label="`Удалить профиль: ${item.name}`" :title="`Удалить профиль: ${item.name}`"
                                @click="deleteProfile(item)"
                            />
                        </div>
                    </div>

                    <div v-if="item.id === currentUserId && !item.anonymousProfile" class="profile-body">
                        <div v-if="config.profileAuthorized || !item.requiresLogin" class="profile-tabs">
                            <button
                                type="button"
                                class="profile-tab-btn"
                                :class="{'is-active': currentProfileTab === 'reading'}"
                                @click="currentProfileTab = 'reading'"
                            >
                                {{ uiText.reading }}
                            </button>
                            <button
                                type="button"
                                class="profile-tab-btn"
                                :class="{'is-active': currentProfileTab === 'lists'}"
                                @click="currentProfileTab = 'lists'"
                            >
                                {{ uiText.lists }}
                            </button>
                            <button
                                type="button"
                                class="profile-tab-btn"
                                :class="{'is-active': currentProfileTab === 'settings'}"
                                @click="currentProfileTab = 'settings'"
                            >
                                {{ uiText.settings }}
                            </button>
                            <button
                                type="button"
                                class="profile-tab-btn"
                                :class="{'is-active': currentProfileTab === 'backup'}"
                                @click="currentProfileTab = 'backup'"
                            >
                                {{ uiText.backup }}
                            </button>
                        </div>

                        <div v-if="!config.profileAuthorized && item.requiresLogin" class="profile-locked">
                            <div>{{ uiText.loginToEdit }}</div>
                            <q-btn class="q-mt-sm" color="primary" dense no-caps @click="loginCurrentProfile(item)">
                                {{ uiText.loginAction }}
                            </q-btn>
                        </div>

                        <CurrentReadingList v-else-if="currentProfileTab === 'reading'" @read="openReader" />

                        <div v-else-if="currentProfileTab === 'lists'" class="reading-progress-box">
                            <div class="reading-progress-actions profile-list-toolbar">
                                <q-btn outline dense no-caps color="primary" icon="la la-list" :label="uiText.manageLists" @click="readingListsDialogVisible = true" />
                            </div>
                            <div v-if="currentReadingLists.length" class="reading-progress-list">
                                <div v-for="list in currentReadingLists" :key="list.id" class="reading-progress-item">
                                    <div class="profile-reading-row">
                                        <div class="profile-reading-copy">
                                            <div class="reading-progress-book">{{ list.name }}</div>
                                            <div class="reading-progress-meta profile-reading-meta">
                                                <span>{{ list.visibility === 'opds' ? 'OPDS' : uiText.private }}</span>
                                                <span>{{ formatBookCountLabel(list.bookCount) }}</span>
                                                <span v-if="Number(list.readCount || 0) > 0">{{ list.readCount }}/{{ list.bookCount }} прочитано</span>
                                            </div>
                                        </div>
                                        <div class="reading-progress-actions profile-reading-actions profile-list-actions">
                                            <q-btn
                                                flat dense no-caps color="primary"
                                                :icon="isReadingListExpanded(list.id) ? 'la la-angle-up' : 'la la-angle-down'"
                                                :aria-expanded="isReadingListExpanded(list.id)"
                                                :label="isReadingListExpanded(list.id) ? uiText.collapseList : uiText.expandList"
                                                @click="toggleReadingListExpanded(list.id)"
                                            />
                                            <q-btn flat dense no-caps color="primary" icon="la la-pen" label="Переименовать"
                                                class="profile-list-compact-action" aria-label="Переименовать" title="Переименовать" @click="renameList(list)" />
                                            <q-btn flat dense no-caps color="negative" icon="la la-trash" label="Удалить"
                                                class="profile-list-compact-action" aria-label="Удалить" title="Удалить" @click="deleteListEntry(list)" />
                                        </div>
                                    </div>
                                    <div
                                        v-if="isReadingListExpanded(list.id) && list.books && list.books.length"
                                        class="profile-list-preview"
                                    >
                                        <div
                                            v-for="book in list.books"
                                            :key="`${list.id}-${book.bookUid}`"
                                            class="profile-list-preview-item"
                                        >
                                            <div class="profile-list-preview-main">
                                                <div class="profile-list-preview-title">
                                                    {{ book.title || uiText.untitledBook }}
                                                </div>
                                                <div v-if="book.author" class="profile-list-preview-meta">
                                                    {{ book.author }}
                                                </div>
                                            </div>
                                            <div class="profile-list-preview-actions">
                                                <q-checkbox :model-value="book.read" dense :label="uiText.readStatus" @update:model-value="toggleListBookRead(list, book, $event)" />
                                                <q-btn flat dense round color="negative" icon="la la-times" title="Убрать из списка"
                                                    :aria-label="`Убрать из списка: ${book.title || uiText.untitledBook}`" @click="removeBookFromList(list, book)" />
                                            </div>
                                        </div>
                                    </div>
                                    <div v-else-if="isReadingListExpanded(list.id)" class="reading-progress-meta">
                                        {{ uiText.listIsEmpty }}
                                    </div>
                                </div>
                            </div>
                            <div v-else class="reading-empty">
                                {{ uiText.noReadingLists }}
                            </div>
                        </div>

                        <div v-else-if="currentProfileTab === 'settings'" class="profile-settings">
                            <section class="profile-settings-section">
                                <h3>Профиль</h3>
                                <div class="profile-settings-fields">
                                    <q-input v-model="editableProfile.name" outlined dense :label="uiText.name" />
                                    <q-input v-model="editableProfile.login" :disable="!!config.profileBoundId" autocomplete="section-edit-profile username" autocapitalize="none" spellcheck="false" outlined dense clearable :label="uiText.login" />
                                </div>
                            </section>
                            <section class="profile-settings-section">
                                <h3>Безопасность</h3>
                                <q-input
                                    v-model="editableProfile.password" outlined dense clearable
                                    :type="editableProfilePasswordVisible ? 'text' : 'password'"
                                    autocomplete="section-edit-profile new-password" :label="uiText.newPassword"
                                >
                                    <template #append>
                                        <q-btn flat round dense :icon="editableProfilePasswordVisible ? 'la la-eye-slash' : 'la la-eye'"
                                            :aria-label="editableProfilePasswordVisible ? 'Скрыть пароль' : 'Показать пароль'"
                                            @click="editableProfilePasswordVisible = !editableProfilePasswordVisible" />
                                    </template>
                                </q-input>
                                <q-input v-if="editableProfile.password || passwordConfirmation"
                                    v-model="passwordConfirmation" outlined dense clearable
                                    :type="editableProfilePasswordVisible ? 'text' : 'password'"
                                    autocomplete="section-edit-profile new-password" label="Повторите новый пароль"
                                    :error="!!passwordConfirmation && !passwordsMatch" error-message="Пароли не совпадают" hide-bottom-space />
                                <ProfileTotpPanel v-if="config.profileAuthorized && config.clientApi?.features?.includes('profileTotp')" />
                            </section>
                            <section class="profile-settings-section">
                                <h3>Отправка книг</h3>
                                <div class="profile-settings-fields">
                                    <q-input v-model="editableProfile.emailTo" outlined dense clearable label="Email" />
                                    <q-input v-model="editableProfile.telegramChatId" outlined dense clearable label="Личный Telegram chat id" hint="Этот личный чат получает книги и доступ к Telegram-боту профиля." />
                                </div>
                                <TelegramAccountPanel />
                            </section>
                            <section class="profile-settings-section">
                                <h3>Подборки</h3>
                                <q-toggle class="profile-toggle" v-model="editableProfile.personalRecommendationsEnabled" label="Персональные рекомендации" />
                                <div class="profile-format-hint">Подбирать книги по вашей истории чтения и полкам. При отключении подборка не рассчитывается на сервере.</div>
                            </section>
                            <section class="profile-settings-section">
                                <h3>Форматы книг</h3>
                                <div class="profile-settings-fields">
                                    <div v-for="formatSetting in formatFields" :key="formatSetting.field">
                                        <q-select
                                            v-model="editableProfile[formatSetting.field]"
                                            :options="formatOptions(formatSetting.field)"
                                            emit-value map-options outlined dense :label="formatSetting.label"
                                        />
                                        <q-checkbox v-if="formatSetting.archive" v-model="editableProfile[formatSetting.archive]" dense label="Отправлять ZIP" class="q-mt-sm" />
                                    </div>
                                </div>
                                <div class="profile-format-hint">
                                    Если формат недоступен для книги, используется исходный. В ZIP упаковывается книга в выбранном формате.
                                </div>
                            </section>
                            <section class="profile-settings-section">
                                <h3>OPDS</h3>
                                <div class="profile-settings-fields">
                                    <q-toggle class="profile-toggle" v-model="editableProfile.opdsEnabled" :disable="!!currentProfile.isAdmin" :label="uiText.showProfileInOpds" />
                                    <q-toggle class="profile-toggle" v-model="editableProfile.opdsAuthEnabled" :disable="!!currentProfile.isAdmin || !editableProfile.opdsEnabled || !editableProfile.login || (!currentProfile.hasPassword && !editableProfile.password)" :label="uiText.requireOpdsAuth" />
                                </div>
                                <div class="profile-format-hint">
                                    {{ currentProfile.isAdmin ? 'Профиль администратора не публикуется в OPDS.' : 'В персональном OPDS выбранный формат предлагается первым. Клиент OPDS может использовать свои предпочтения.' }}
                                </div>
                            </section>
                            <KoSyncSettings class="profile-settings-section" :user-id="currentUserId" />
                            <section v-if="!currentProfile.isAdmin && profileGenreBadge(currentProfile)" class="profile-settings-section">
                                <h3>Ограничение жанров</h3>
                                <div class="profile-format-hint">
                                    {{ genreFilterSummary(currentProfile.genreFilter) }}. Изменять ограничения жанров может только администратор.
                                </div>
                            </section>
                            <div class="profile-submit-row">
                                <q-btn v-if="config.profileAuthorized" unelevated no-caps color="primary" label="Сохранить изменения" :disable="!passwordsMatch" :loading="savingProfile" @click="saveCurrentProfile" />
                            </div>
                        </div>

                        <div v-else-if="currentProfileTab === 'backup'" class="profile-backup-panel">
                            <div class="profile-backup-copy">
                                <div class="profile-backup-title">{{ uiText.profileBackupTitle }}</div>
                                <div class="profile-backup-hint">{{ uiText.profileBackupHint }}</div>
                            </div>
                            <div class="profile-backup-actions">
                                <q-btn outline dense no-caps color="primary" icon="la la-file-export" :loading="profileBackupLoading" @click="exportProfileBackup">
                                    {{ uiText.exportProfileBackup }}
                                </q-btn>
                                <q-btn outline dense no-caps color="primary" icon="la la-file-import" :loading="profileBackupLoading" @click="openProfileBackupImport">
                                    {{ uiText.importProfileBackup }}
                                </q-btn>
                                <input
                                    ref="profileBackupImportInput"
                                    type="file"
                                    accept="application/json,.json"
                                    style="display: none"
                                    @change="onProfileBackupImportSelected"
                                />
                            </div>
                        </div>
                    </div>

                    <div v-if="item.id === currentUserId && item.opdsEnabled && !item.isAdmin" class="opds-link">
                        OPDS: <code>{{ opdsUrl(item.publicId || item.id) }}</code>
                        <div v-if="item.opdsAuthEnabled" class="opds-link-hint">
                            {{ uiText.opdsAuthHint }}
                        </div>
                    </div>
                </div>
            </div>
            </template>
        </div>

        <ReadingListsDialog
            v-model="readingListsDialogVisible"
            @update:modelValue="onReadingListsDialogToggle"
        />

        <template #footer>
            <template v-if="showCreateProfileForm">
                <q-btn flat no-caps :disable="creatingProfile" @click="cancelCreateProfile">{{ uiText.cancel }}</q-btn>
                <q-btn unelevated no-caps color="primary" :loading="creatingProfile" :disable="!String(newProfile.name || '').trim()" @click="createProfile">{{ uiText.create }}</q-btn>
            </template>
            <q-btn v-else class="q-px-md q-ml-sm" color="primary" dense no-caps @click="dialogVisible = false">
                {{ uiText.close }}
            </q-btn>
        </template>
        <q-dialog :model-value="!!otpAdminTarget" :persistent="otpAdminBusy" @update:model-value="value => {if (!value) closeOtpAdmin();}">
            <q-card class="profile-otp-reset" aria-labelledby="otp-admin-title">
                <q-card-section>
                    <h2 id="otp-admin-title">{{ otpAdminAction === 'reset' ? 'Сброс двухфакторной авторизации' : otpAdminLabel }}</h2>
                    <p v-if="otpAdminAction === 'reset'">
                        Сессии, резервные коды и пароль OPDS профиля «{{ otpAdminTarget?.name }}» будут отозваны.
                        {{ otpAdminTarget?.otpRequired || config.profileAuthPolicy?.otpRequired ? 'При следующем входе пользователь настроит OTP заново.' : 'Двухфакторный вход будет отключён.' }}
                    </p>
                    <p v-else-if="otpAdminTarget?.otpRequired">Профиль «{{ otpAdminTarget.name }}» сможет отключить OTP в настройках. Уже настроенный OTP продолжит действовать.</p>
                    <p v-else>Для профиля «{{ otpAdminTarget?.name }}» понадобится OTP. Если он ещё не настроен, при следующем входе появится QR-код настройки.</p>
                </q-card-section>
                <form @focusout.capture="syncOtpAdminFields($event.currentTarget)" @submit.prevent="confirmOtpAdmin">
                    <q-card-section class="profile-otp-reset__fields">
                        <q-input v-model="otpAdminPassword" name="password" type="password" label="Пароль администратора" autocomplete="current-password"
                            autofocus outlined dense :disable="otpAdminBusy" />
                        <q-input v-if="currentProfile.otpEnabled" v-model="otpAdminCode" name="otp" label="Код из приложения или резервный код"
                            autocomplete="one-time-code" autocapitalize="off" spellcheck="false" maxlength="64" outlined dense :disable="otpAdminBusy" />
                        <p v-if="otpAdminError" class="text-negative" role="alert">{{ otpAdminError }}</p>
                    </q-card-section>
                    <q-card-actions align="right">
                        <q-btn flat no-caps label="Отмена" :disable="otpAdminBusy" @click="closeOtpAdmin" />
                        <q-btn unelevated no-caps :color="otpAdminAction === 'reset' ? 'negative' : 'primary'" type="submit" :label="otpAdminLabel" :loading="otpAdminBusy" />
                    </q-card-actions>
                </form>
            </q-card>
        </q-dialog>
        <q-dialog :model-value="!!authPolicyDraft" :persistent="authPolicyBusy" @update:model-value="value => {if (!value) closeAuthPolicy();}">
            <q-card v-if="authPolicyDraft" class="profile-otp-reset" aria-labelledby="auth-policy-title">
                <q-card-section>
                    <h2 id="auth-policy-title">Безопасность входа</h2>
                </q-card-section>
                <form @focusout.capture="syncAuthPolicyFields($event.currentTarget)" @submit.prevent="saveAuthPolicy">
                    <q-card-section class="profile-otp-reset__fields">
                        <q-toggle v-model="authPolicyDraft.otpRequired" :disable="authPolicyBusy || (!currentProfile.otpEnabled && !authPolicyDraft.otpRequired)" label="Требовать пароль и OTP для всех" />
                        <p v-if="!currentProfile.otpEnabled && !authPolicyDraft.otpRequired">Сначала настройте OTP в своём профиле.</p>
                        <p v-else-if="authPolicyDraft.otpRequired">Гостевой доступ будет закрыт. Пользователи без OTP настроят его при следующем веб-входе.</p>
                        <q-toggle v-model="authPolicyDraft.trustedBrowsersEnabled" :disable="authPolicyBusy" label="Разрешить доверенные браузеры по HTTPS" />
                        <q-input v-if="authPolicyDraft.trustedBrowsersEnabled" v-model.number="authPolicyDraft.trustedBrowserDays" type="number" min="1" max="180" step="1"
                            label="Срок доверия в днях" hint="От 1 до 180" outlined dense :disable="authPolicyBusy" />
                        <p v-if="authPolicyDraft.trustedBrowsersEnabled">При входе по HTTPS отметьте «Запомнить это устройство» и введите код из приложения. Затем для входа в тот же профиль достаточно пароля.</p>
                        <q-input v-model="authPolicyPassword" name="password" type="password" label="Пароль администратора" autocomplete="current-password" outlined dense :disable="authPolicyBusy" />
                        <q-input v-if="currentProfile.otpEnabled" v-model="authPolicyCode" name="otp" label="Код из приложения или резервный код" autocomplete="one-time-code"
                            autocapitalize="off" spellcheck="false" maxlength="64" outlined dense :disable="authPolicyBusy" />
                        <p v-if="authPolicyError" class="text-negative" role="alert">{{ authPolicyError }}</p>
                    </q-card-section>
                    <q-card-actions align="right">
                        <q-btn flat no-caps label="Отмена" :disable="authPolicyBusy" @click="closeAuthPolicy" />
                        <q-btn unelevated no-caps color="primary" type="submit" label="Сохранить" :loading="authPolicyBusy" />
                    </q-card-actions>
                </form>
            </q-card>
        </q-dialog>
        <q-dialog :model-value="!!genreFilterTarget" :persistent="genreFilterBusy || genrePresetBusy" @update:model-value="value => {if (!value) closeGenreFilterDialog();}">
            <q-card v-if="genreFilterTarget" class="profile-genre-dialog" aria-labelledby="genre-filter-dialog-title">
                <q-card-section>
                    <h2 id="genre-filter-dialog-title">Ограничение жанров: {{ genreFilterTarget.name }}</h2>
                </q-card-section>
                <q-card-section class="profile-genre-dialog__body">
                    <ProfileGenreFilterEditor
                        v-model="genreFilterDraft"
                        :genre-tree="genreTree"
                        :custom-presets="customGenrePresets"
                        :busy="genreFilterBusy || genrePresetBusy"
                        :loading-genres="genreTreeLoading"
                        @save-preset="saveGenrePreset"
                        @delete-preset="deleteGenrePreset"
                    />
                    <p v-if="genreFilterError" class="text-negative q-mt-sm q-mb-none" role="alert">{{ genreFilterError }}</p>
                </q-card-section>
                <q-card-actions align="right">
                    <q-btn flat no-caps label="Отмена" :disable="genreFilterBusy || genrePresetBusy" @click="closeGenreFilterDialog" />
                    <q-btn unelevated no-caps color="primary" label="Сохранить" :loading="genreFilterBusy" :disable="genrePresetBusy" @click="saveUserGenreFilter" />
                </q-card-actions>
            </q-card>
        </q-dialog>
    </Dialog>
</template>

<script>
import {defineAsyncComponent} from 'vue';
import vueComponent from '../../vueComponent.js';
import Dialog from '../../share/Dialog.vue';
import TelegramAccountPanel from '../../Library/TelegramAccountPanel.vue';
import ReadingListsDialog from '../ReadingListsDialog/ReadingListsDialog.vue';
import KoSyncSettings from './KoSyncSettings.vue';
import ProfileGenreFilterEditor from './ProfileGenreFilterEditor.vue';
import ProfileLogout from '../../share/ProfileLogout.vue';
import StorageWarningBanner from '../../share/StorageWarningBanner.vue';
import CurrentReadingList from '../../Library/CurrentReadingList.vue';
const bookFormats = require('../../../../shared/BookFormats');
const profileGenreFilter = require('../../../../shared/ProfileGenreFilter');

const componentOptions = {
    components: {
        TelegramAccountPanel,
        CurrentReadingList,
        ProfileTotpPanel: defineAsyncComponent(() => import('../../Library/ProfileTotpPanel.vue')),
        Dialog,
        ReadingListsDialog,
        KoSyncSettings,
        ProfileGenreFilterEditor,
        ProfileLogout,
        StorageWarningBanner,
    },
    watch: {
        'currentProfile.telegramChatId'(chatId) {
            const next = chatId || '';
            if (this.editableProfile.telegramChatId === this.savedTelegramChatId)
                this.editableProfile.telegramChatId = next;
            this.savedTelegramChatId = next;
        },
        modelValue(newValue) {
            this.dialogVisible = newValue;
            if (newValue)
                this.loadProfiles({tab: this.initialTab});
        },
        dialogVisible(newValue) {
            this.$emit('update:modelValue', newValue);
            if (!newValue) {
                this.closeOtpAdmin();
                this.closeAuthPolicy();
                this.closeGenreFilterDialog();
            }
        },
    },
};

class UserProfilesDialog {
    _options = componentOptions;
    _props = {
        modelValue: Boolean,
        initialTab: String,
    };

    dialogVisible = false;
    profiles = [];
    currentProfileTab = 'reading';
    currentReadingLists = [];
    expandedReadingLists = {};
    profileBackupLoading = false;
    readingListsDialogVisible = false;
    showCreateProfileForm = false;
    newProfilePasswordVisible = false;
    editableProfilePasswordVisible = false;
    passwordConfirmation = '';

    get passwordsMatch() {
        return (this.editableProfile.password || '') === (this.passwordConfirmation || '');
    }
    creatingProfile = false;
    savingProfile = false;
    profileBlockPendingId = '';
    editableProfile = this.makeEmptyEditable();
    savedTelegramChatId = '';
    newProfile = this.makeEmptyNew();
    otpAdminTarget = null;
    otpAdminAction = '';
    otpAdminBusy = false;
    otpAdminPassword = '';
    otpAdminCode = '';
    otpAdminError = '';
    authPolicyDraft = null;
    authPolicyBusy = false;
    authPolicyError = '';
    authPolicyPassword = '';
    authPolicyCode = '';
    genreTree = [];
    genreTreeLoading = false;
    genreFilterTarget = null;
    genreFilterDraft = profileGenreFilter.emptyFilter();
    genreFilterBusy = false;
    genreFilterError = '';
    genrePresetBusy = false;

    created() {
        this.api = this.$root.api;
        this.commit = this.$store.commit;
    }

    mounted() {
        if (this.modelValue) {
            this.dialogVisible = true;
            this.loadProfiles({tab: this.initialTab});
        }
    }

    get config() {
        return this.$store.state.config;
    }

    get currentUserId() {
        return this.$store.state.settings.currentUserId || this.config.currentUserId || '';
    }

    get currentProfile() {
        return this.config.currentUserProfile || {};
    }

    get canManageOtpPolicy() {
        return this.canManageProfiles && !this.config.profileBoundId && this.config.clientApi?.features?.includes('adminProfileTotpPolicy');
    }

    get canManageProfileBlocking() {
        return this.canManageProfiles && this.config.clientApi?.features?.includes('adminProfileBlock');
    }

    get canManageGenreFilters() {
        return this.canManageProfiles && this.config.clientApi?.features?.includes('profileGenreFilter');
    }

    get customGenrePresets() {
        return Array.isArray(this.config.genreFilterPresets) ? this.config.genreFilterPresets : [];
    }

    get otpAdminLabel() {
        return this.otpAdminAction === 'reset' ? 'Сбросить OTP' : this.otpPolicyLabel(this.otpAdminTarget);
    }


    get displayProfiles() {
        return [...this.profiles].sort((a, b) => Number(b.id === this.currentUserId) - Number(a.id === this.currentUserId));
    }

    get downloadFormatOptions() {
        return this.formatOptions('defaultDownloadFormat');
    }

    get formatFields() {
        return [
            {field:'defaultDownloadFormat', label:'Скачивание'},
            {field:'defaultOpdsFormat', label:'OPDS'},
            {field:'defaultEmailFormat', label:'Email', archive:'emailAsZip'},
            {field:'defaultTelegramFormat', label:'Telegram', archive:'telegramAsZip'},
        ];
    }

    formatOptions(field) {
        const options = [{value:'original', label:'Исходный формат'},
            ...bookFormats.configured(this.config).map(value => ({value, label:value.toUpperCase()}))];
        const current = bookFormats.normalize(this.editableProfile[field]);
        if (!options.some(option => option.value === current))
            options.push({value:current, label:`${current.toUpperCase()} (недоступен)`, disable:true});
        return options;
    }

    get canManageProfiles() {
        return !!(this.config.profileAuthorized && this.currentProfile.isAdmin);
    }

    get canViewAllProfiles() {
        return !!(this.config.profileAuthorized && this.currentProfile.isAdmin);
    }

    get currentAnonymousProfile() {
        return !!this.currentProfile.anonymousProfile;
    }

    get uiText() {
        return {
            dialogTitle: '\u041f\u0440\u043e\u0444\u0438\u043b\u0438 \u043f\u043e\u043b\u044c\u0437\u043e\u0432\u0430\u0442\u0435\u043b\u0435\u0439',
            createProfile: '\u0421\u043e\u0437\u0434\u0430\u0442\u044c \u043f\u0440\u043e\u0444\u0438\u043b\u044c',
            showCreateForm: '\u041d\u043e\u0432\u044b\u0439 \u043f\u0440\u043e\u0444\u0438\u043b\u044c',
            hideCreateForm: '\u0421\u043a\u0440\u044b\u0442\u044c \u0444\u043e\u0440\u043c\u0443',
            profileName: '\u0418\u043c\u044f \u043f\u0440\u043e\u0444\u0438\u043b\u044f',
            name: '\u0418\u043c\u044f',
            login: '\u041b\u043e\u0433\u0438\u043d',
            password: '\u041f\u0430\u0440\u043e\u043b\u044c',
            newPassword: '\u041d\u043e\u0432\u044b\u0439 \u043f\u0430\u0440\u043e\u043b\u044c',
            emailTo: 'Email \u0434\u043b\u044f \u043e\u0442\u043f\u0440\u0430\u0432\u043a\u0438',
            showProfileInOpds: '\u041f\u043e\u043a\u0430\u0437\u044b\u0432\u0430\u0442\u044c \u043f\u0440\u043e\u0444\u0438\u043b\u044c \u0432 OPDS',
            requireOpdsAuth: '\u0422\u0440\u0435\u0431\u043e\u0432\u0430\u0442\u044c \u043f\u0430\u0440\u043e\u043b\u044c \u0434\u043b\u044f OPDS',
            opdsAuthHint: '\u0412 OPDS-\u0447\u0438\u0442\u0430\u043b\u043a\u0435 \u0443\u043a\u0430\u0436\u0438\u0442\u0435 \u043b\u043e\u0433\u0438\u043d \u0438 \u043f\u0430\u0440\u043e\u043b\u044c \u044d\u0442\u043e\u0433\u043e \u043f\u0440\u043e\u0444\u0438\u043b\u044f.',
            adminNotInOpds: '\u041f\u0440\u043e\u0444\u0438\u043b\u044c \u0430\u0434\u043c\u0438\u043d\u0438\u0441\u0442\u0440\u0430\u0442\u043e\u0440\u0430 \u043d\u0435 \u043f\u0443\u0431\u043b\u0438\u043a\u0443\u0435\u0442\u0441\u044f \u0432 OPDS.',
            create: '\u0421\u043e\u0437\u0434\u0430\u0442\u044c',
            adminOnly: '\u0421\u043e\u0437\u0434\u0430\u0432\u0430\u0442\u044c \u0438 \u0443\u0434\u0430\u043b\u044f\u0442\u044c \u043f\u0440\u043e\u0444\u0438\u043b\u0438 \u043c\u043e\u0436\u0435\u0442 \u0442\u043e\u043b\u044c\u043a\u043e \u0430\u0434\u043c\u0438\u043d\u0438\u0441\u0442\u0440\u0430\u0442\u043e\u0440.',
            availableProfiles: '\u0414\u043e\u0441\u0442\u0443\u043f\u043d\u044b\u0435 \u043f\u0440\u043e\u0444\u0438\u043b\u0438',
            loginOtherProfile: '\u0412\u043e\u0439\u0442\u0438 \u0432 \u0434\u0440\u0443\u0433\u043e\u0439 \u043f\u0440\u043e\u0444\u0438\u043b\u044c',
            noProfiles: '\u041f\u0440\u043e\u0444\u0438\u043b\u0435\u0439 \u043f\u043e\u043a\u0430 \u043d\u0435\u0442',
            current: '\u0422\u0435\u043a\u0443\u0449\u0438\u0439',
            loginNotCompleted: '\u0412\u0445\u043e\u0434 \u043d\u0435 \u0432\u044b\u043f\u043e\u043b\u043d\u0435\u043d',
            select: '\u0412\u044b\u0431\u0440\u0430\u0442\u044c',
            reading: '\u0427\u0442\u0435\u043d\u0438\u0435',
            lists: '\u0421\u043f\u0438\u0441\u043a\u0438',
            settings: '\u041d\u0430\u0441\u0442\u0440\u043e\u0439\u043a\u0438',
            backup: '\u0411\u044d\u043a\u0430\u043f',
            profileBackupTitle: '\u0411\u044d\u043a\u0430\u043f \u043f\u0440\u043e\u0444\u0438\u043b\u044f',
            profileBackupHint: '\u0421\u043e\u0445\u0440\u0430\u043d\u044f\u0435\u0442 \u043b\u0438\u0447\u043d\u044b\u0435 \u0441\u043f\u0438\u0441\u043a\u0438, \u043f\u0440\u043e\u0433\u0440\u0435\u0441\u0441 \u0447\u0442\u0435\u043d\u0438\u044f, \u0437\u0430\u043a\u043b\u0430\u0434\u043a\u0438, \u0441\u043a\u0440\u044b\u0442\u044b\u0435 \u043a\u043d\u0438\u0433\u0438 \u0438 \u043d\u0430\u0441\u0442\u0440\u043e\u0439\u043a\u0438 \u0447\u0438\u0442\u0430\u043b\u043a\u0438. \u041f\u0430\u0440\u043e\u043b\u044c \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u043d\u0435 \u044d\u043a\u0441\u043f\u043e\u0440\u0442\u0438\u0440\u0443\u0435\u0442\u0441\u044f.',
            exportProfileBackup: '\u0421\u043a\u0430\u0447\u0430\u0442\u044c JSON',
            importProfileBackup: '\u0412\u043e\u0441\u0441\u0442\u0430\u043d\u043e\u0432\u0438\u0442\u044c JSON',
            profileBackupReady: '\u0411\u044d\u043a\u0430\u043f \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u0441\u043a\u0430\u0447\u0430\u043d',
            profileBackupImportConfirm: '\u0412\u043e\u0441\u0441\u0442\u0430\u043d\u043e\u0432\u0438\u0442\u044c JSON-\u0431\u044d\u043a\u0430\u043f \u0432 \u0442\u0435\u043a\u0443\u0449\u0438\u0439 \u043f\u0440\u043e\u0444\u0438\u043b\u044c? \u0421\u043f\u0438\u0441\u043a\u0438, \u043f\u0440\u043e\u0433\u0440\u0435\u0441\u0441, \u0437\u0430\u043a\u043b\u0430\u0434\u043a\u0438 \u0438 \u043b\u0438\u0447\u043d\u044b\u0435 \u043d\u0430\u0441\u0442\u0440\u043e\u0439\u043a\u0438 \u0431\u0443\u0434\u0443\u0442 \u0434\u043e\u0431\u0430\u0432\u043b\u0435\u043d\u044b \u0438\u043b\u0438 \u043e\u0431\u043d\u043e\u0432\u043b\u0435\u043d\u044b.',
            profileBackupImported: '\u0411\u044d\u043a\u0430\u043f \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u0432\u043e\u0441\u0441\u0442\u0430\u043d\u043e\u0432\u043b\u0435\u043d',
            loginToEdit: '\u0414\u043b\u044f \u0440\u0435\u0434\u0430\u043a\u0442\u0438\u0440\u043e\u0432\u0430\u043d\u0438\u044f \u044d\u0442\u043e\u0433\u043e \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u0432\u043e\u0439\u0434\u0438\u0442\u0435 \u043f\u043e \u043b\u043e\u0433\u0438\u043d\u0443 \u0438 \u043f\u0430\u0440\u043e\u043b\u044e.',
            loginAction: '\u0412\u043e\u0439\u0442\u0438',
            series: '\u0421\u0435\u0440\u0438\u044f',
            read: '\u0427\u0438\u0442\u0430\u0442\u044c',
            remove: '\u0423\u0431\u0440\u0430\u0442\u044c',
            manageLists: '\u0423\u043f\u0440\u0430\u0432\u043b\u044f\u0442\u044c \u0441\u043f\u0438\u0441\u043a\u0430\u043c\u0438',
            rename: '\u041f\u0435\u0440\u0435\u0438\u043c\u0435\u043d\u043e\u0432\u0430\u0442\u044c',
            delete: '\u0423\u0434\u0430\u043b\u0438\u0442\u044c',
            private: '\u041b\u0438\u0447\u043d\u044b\u0439',
            noReadingLists: '\u0414\u043b\u044f \u044d\u0442\u043e\u0433\u043e \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u043f\u043e\u043a\u0430 \u043d\u0435\u0442 \u0441\u043f\u0438\u0441\u043a\u043e\u0432 \u0447\u0442\u0435\u043d\u0438\u044f.',
            listIsEmpty: '\u0412 \u044d\u0442\u043e\u043c \u0441\u043f\u0438\u0441\u043a\u0435 \u043f\u043e\u043a\u0430 \u043d\u0435\u0442 \u043a\u043d\u0438\u0433.',
            moreBooks: '\u0415\u0449\u0451 {count} \u043a\u043d\u0438\u0433',
            expandList: '\u0420\u0430\u0437\u0432\u0435\u0440\u043d\u0443\u0442\u044c',
            collapseList: '\u0421\u0432\u0435\u0440\u043d\u0443\u0442\u044c',
            listCollapsedHint: '\u0421\u043f\u0438\u0441\u043e\u043a \u0441\u0432\u0435\u0440\u043d\u0443\u0442, \u0432\u043d\u0443\u0442\u0440\u0438 {count} \u043a\u043d\u0438\u0433',
            untitledBook: '\u0411\u0435\u0437 \u043d\u0430\u0437\u0432\u0430\u043d\u0438\u044f',
            errorTitle: '\u041e\u0448\u0438\u0431\u043a\u0430',
            removeBookFromListConfirm: '\u0423\u0431\u0440\u0430\u0442\u044c \u043a\u043d\u0438\u0433\u0443 \u00ab{title}\u00bb \u0438\u0437 \u0441\u043f\u0438\u0441\u043a\u0430 \u00ab{list}\u00bb?',
            removeBookFromListSuccess: '\u041a\u043d\u0438\u0433\u0430 \u0443\u0431\u0440\u0430\u043d\u0430 \u0438\u0437 \u0441\u043f\u0438\u0441\u043a\u0430',
            readStatus: '\u041f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043e',
            renameListPrompt: '\u0412\u0432\u0435\u0434\u0438\u0442\u0435 \u043d\u043e\u0432\u043e\u0435 \u043d\u0430\u0437\u0432\u0430\u043d\u0438\u0435 \u0441\u043f\u0438\u0441\u043a\u0430:',
            renameListTitle: '\u041f\u0435\u0440\u0435\u0438\u043c\u0435\u043d\u043e\u0432\u0430\u0442\u044c \u0441\u043f\u0438\u0441\u043e\u043a',
            nameRequired: '\u041d\u0430\u0437\u0432\u0430\u043d\u0438\u0435 \u043d\u0435 \u0434\u043e\u043b\u0436\u043d\u043e \u0431\u044b\u0442\u044c \u043f\u0443\u0441\u0442\u044b\u043c',
            renameListSuccess: '\u0421\u043f\u0438\u0441\u043e\u043a \u043f\u0435\u0440\u0435\u0438\u043c\u0435\u043d\u043e\u0432\u0430\u043d',
            deleteListConfirm: '\u0423\u0434\u0430\u043b\u0438\u0442\u044c \u0441\u043f\u0438\u0441\u043e\u043a \u00ab{name}\u00bb?',
            deleteListTitle: '\u0423\u0434\u0430\u043b\u0435\u043d\u0438\u0435 \u0441\u043f\u0438\u0441\u043a\u0430',
            deleteListSuccess: '\u0421\u043f\u0438\u0441\u043e\u043a \u0443\u0434\u0430\u043b\u0451\u043d',
            profileSaved: '\u041f\u0440\u043e\u0444\u0438\u043b\u044c \u0441\u043e\u0445\u0440\u0430\u043d\u0451\u043d',
            deleteProfileConfirm: '\u0423\u0434\u0430\u043b\u0438\u0442\u044c \u043f\u0440\u043e\u0444\u0438\u043b\u044c \u00ab{name}\u00bb \u0432\u043c\u0435\u0441\u0442\u0435 \u0441\u043e \u0432\u0441\u0435\u043c\u0438 \u0435\u0433\u043e \u0441\u043f\u0438\u0441\u043a\u0430\u043c\u0438?',
            deleteProfileTitle: '\u0423\u0434\u0430\u043b\u0435\u043d\u0438\u0435 \u043f\u0440\u043e\u0444\u0438\u043b\u044f',
            resetPasswordPrompt: '\u0412\u0432\u0435\u0434\u0438\u0442\u0435 \u043d\u043e\u0432\u044b\u0439 \u043f\u0430\u0440\u043e\u043b\u044c \u0434\u043b\u044f \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u00ab{name}\u00bb:',
            resetPasswordTitle: '\u0421\u0431\u0440\u043e\u0441 \u043f\u0430\u0440\u043e\u043b\u044f',
            passwordRequired: '\u041f\u0430\u0440\u043e\u043b\u044c \u043d\u0435 \u0434\u043e\u043b\u0436\u0435\u043d \u0431\u044b\u0442\u044c \u043f\u0443\u0441\u0442\u044b\u043c',
            resetPasswordSuccess: '\u041f\u0430\u0440\u043e\u043b\u044c \u043f\u0440\u043e\u0444\u0438\u043b\u044f \u00ab{name}\u00bb \u043e\u0431\u043d\u043e\u0432\u043b\u0451\u043d',
            cancel: '\u041e\u0442\u043c\u0435\u043d\u0430',
            close: '\u0417\u0430\u043a\u0440\u044b\u0442\u044c',
        };
    }

    makeEmptyNew() {
        return {
            name: '',
            login: '',
            password: '',
            emailTo: '',
            telegramChatId: '',
            opdsEnabled: true,
            opdsAuthEnabled: false,
            genreFilter: profileGenreFilter.emptyFilter(),
        };
    }

    makeEmptyEditable() {
        return {
            name: '',
            login: '',
            password: '',
            emailTo: '',
            telegramChatId: '',
            defaultDownloadFormat: 'original',
            defaultEmailFormat: 'original',
            defaultTelegramFormat: 'original',
            defaultOpdsFormat: 'original',
            emailAsZip: false,
            telegramAsZip: false,
            personalRecommendationsEnabled: true,
            opdsEnabled: true,
            opdsAuthEnabled: false,
        };
    }

    async refreshConfig() {
        await this.api.updateConfig();
    }

    syncEditableProfile() {
        const current = this.config.currentUserProfile || {};
        this.savedTelegramChatId = current.telegramChatId || '';
        this.editableProfilePasswordVisible = false;
        this.passwordConfirmation = '';
        this.editableProfile = {
            name: current.name || '',
            login: current.login || '',
            password: '',
            emailTo: current.emailTo || '',
            telegramChatId: current.telegramChatId || '',
            defaultDownloadFormat: bookFormats.normalize(current.defaultDownloadFormat),
            defaultEmailFormat: bookFormats.preference(current, 'email'),
            defaultTelegramFormat: bookFormats.preference(current, 'telegram'),
            defaultOpdsFormat: bookFormats.preference(current, 'opds'),
            emailAsZip: current.emailAsZip === true,
            telegramAsZip: current.telegramAsZip === true,
            personalRecommendationsEnabled: current.personalRecommendationsEnabled !== false,
            opdsEnabled: current.opdsEnabled !== false,
            opdsAuthEnabled: current.opdsAuthEnabled === true,
        };
    }

    async loadProfiles({preserveState = false, tab = 'reading'} = {}) {
        await this.refreshConfig();
        const sourceProfiles = (this.canViewAllProfiles
            ? (this.config.userProfiles || [])
            : [this.currentProfile].filter(Boolean));

        this.profiles = sourceProfiles.map((item) => ({
            id: item.id,
            name: item.name || '',
            login: item.login || '',
            publicId: item.login || item.id,
            requiresLogin: !!item.requiresLogin,
            blocked: item.blocked === true,
            otpEnabled: item.otpEnabled === true,
            otpRequired: item.otpRequired === true,
            isAdmin: !!item.isAdmin,
            opdsEnabled: item.opdsEnabled !== false,
            opdsAuthEnabled: item.opdsAuthEnabled === true,
            anonymousProfile: !!item.anonymousProfile,
            genreFilter: profileGenreFilter.normalizeFilter(item.genreFilter, {isAdmin: !!item.isAdmin}),
        }));
        if (!preserveState) {
            this.currentProfileTab = tab;
        }
        this.newProfilePasswordVisible = false;
        this.syncEditableProfile();
        await this.loadCurrentReadingLists();
    }

    async loadCurrentReadingLists() {
        this.currentReadingLists = [];
        if (this.currentAnonymousProfile)
            return;
        if (!(this.config.profileAuthorized || !this.currentProfile.hasPassword))
            return;

        try {
            const expandedState = {...this.expandedReadingLists};
            const result = await this.api.getReadingLists('');
            const lists = (result && Array.isArray(result.lists) ? result.lists : []);
            const detailedLists = await Promise.all(lists.map(async(list) => {
                const normalized = Object.assign({}, list, {
                    previewBooks: [],
                    hiddenBookCount: 0,
                    books: [],
                });

                try {
                    const detail = await this.api.getReadingList(list.id);
                    const books = (detail && Array.isArray(detail.books) ? detail.books : []);
                    normalized.books = books.map((book) => ({
                        bookUid: String(book.bookUid || book._uid || '').trim(),
                        title: String(book.title || '').trim(),
                        author: String(book.author || '').trim(),
                        read: !!(book._readingListRead || book.read),
                    }));
                    normalized.previewBooks = books.slice(0, 4).map((book) => ({
                        bookUid: String(book.bookUid || book._uid || '').trim(),
                        title: String(book.title || '').trim(),
                        author: String(book.author || '').trim(),
                    }));
                    normalized.hiddenBookCount = Math.max(0, books.length - normalized.previewBooks.length);
                } catch (e) {
                    normalized.previewBooks = [];
                    normalized.hiddenBookCount = 0;
                }

                return normalized;
            }));
            this.currentReadingLists = detailedLists;
            this.expandedReadingLists = detailedLists.reduce((acc, list) => {
                const key = String(list.id);
                acc[key] = !!expandedState[key];
                return acc;
            }, {});
        } catch (e) {
            this.currentReadingLists = [];
            this.expandedReadingLists = {};
        }
    }

    isReadingListExpanded(listId) {
        return !!this.expandedReadingLists[String(listId)];
    }

    toggleReadingListExpanded(listId) {
        const key = String(listId);
        this.expandedReadingLists = {
            ...this.expandedReadingLists,
            [key]: !this.expandedReadingLists[key],
        };
    }

    formatBookCountLabel(value) {
        const count = Math.max(0, Math.round(Number(value || 0) || 0));
        const mod10 = count % 10;
        const mod100 = count % 100;
        let noun = 'книг';
        if (mod10 === 1 && mod100 !== 11)
            noun = 'книга';
        else if (mod10 >= 2 && mod10 <= 4 && !(mod100 >= 12 && mod100 <= 14))
            noun = 'книги';

        return `${count} ${noun}`;
    }

    downloadJson(data, fileName) {
        const blob = new Blob([JSON.stringify(data, null, 2)], {type: 'application/json;charset=utf-8'});
        const href = window.URL.createObjectURL(blob);
        const link = document.createElement('a');
        link.href = href;
        link.download = fileName;
        document.body.appendChild(link);
        link.click();
        link.remove();

        setTimeout(() => {
            window.URL.revokeObjectURL(href);
        }, 1000);
    }

    async exportProfileBackup() {
        this.profileBackupLoading = true;
        try {
            const data = await this.api.exportReadingLists();
            const stamp = new Date().toISOString().substring(0, 10);
            const login = String((this.currentProfile && (this.currentProfile.login || this.currentProfile.id)) || 'profile')
                .replace(/[^a-z0-9._-]+/gi, '-')
                .replace(/^-+|-+$/g, '') || 'profile';
            this.downloadJson(data, `inpx-web-profile-${login}-${stamp}.json`);
            this.$root.notify.success(this.uiText.profileBackupReady);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        } finally {
            this.profileBackupLoading = false;
        }
    }

    openProfileBackupImport() {
        const inputRef = this.$refs.profileBackupImportInput;
        const input = Array.isArray(inputRef) ? inputRef[0] : inputRef;
        if (!input)
            return;

        input.value = '';
        input.click();
    }

    async onProfileBackupImportSelected(event) {
        const input = event && event.target;
        const file = input && input.files && input.files[0];
        if (!file)
            return;

        const confirmed = await this.$root.stdDialog.confirm(
            this.uiText.profileBackupImportConfirm,
            this.uiText.profileBackupTitle,
        );
        if (!confirmed) {
            input.value = '';
            return;
        }

        this.profileBackupLoading = true;
        try {
            const data = JSON.parse(await file.text());
            await this.api.importReadingLists(data);
            await this.loadProfiles({preserveState: true});
            this.$root.notify.success(this.uiText.profileBackupImported);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        } finally {
            this.profileBackupLoading = false;
            if (input)
                input.value = '';
        }
    }

    openReader(book = {}) {
        const bookUid = String(book.bookUid || '').trim();
        if (!bookUid)
            return;

        this.dialogVisible = false;
        this.$router.push({path: '/reader', query: {bookUid}});
    }

    async renameList(item) {
        const response = await this.$root.stdDialog.prompt(this.uiText.renameListPrompt, this.uiText.renameListTitle, {
            inputValue: item.name,
            inputValidator: (value) => (String(value || '').trim() ? true : this.uiText.nameRequired),
        });
        if (!response || response === false)
            return;

        try {
            await this.api.renameReadingList(item.id, response.value);
            await this.loadCurrentReadingLists();
            this.$root.notify.success(this.uiText.renameListSuccess);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        }
    }

    async deleteListEntry(item) {
        const confirmed = await this.$root.stdDialog.confirm(
            this.uiText.deleteListConfirm.replace('{name}', String(item.name || '')),
            this.uiText.deleteListTitle,
        );
        if (!confirmed)
            return;

        try {
            await this.api.deleteReadingList(item.id);
            await this.loadCurrentReadingLists();
            this.$root.notify.success(this.uiText.deleteListSuccess);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        }
    }

    async toggleListBookRead(list = {}, book = {}, read = false) {
        const listId = String(list.id || '').trim();
        const bookUid = String(book.bookUid || '').trim();
        if (!listId || !bookUid)
            return;

        try {
            await this.api.setReadingListBookRead(listId, bookUid, read);
            if (!!book.read !== !!read)
                list.readCount = Math.max(0, (Number(list.readCount || 0) || 0) + (read ? 1 : -1));
            book.read = !!read;
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
            await this.loadCurrentReadingLists();
            this.expandedReadingLists = {
                ...this.expandedReadingLists,
                [listId]: true,
            };
        }
    }

    async removeBookFromList(list = {}, book = {}) {
        const listId = String(list.id || '').trim();
        const bookUid = String(book.bookUid || '').trim();
        if (!listId || !bookUid)
            return;

        const confirmed = await this.$root.stdDialog.confirm(
            this.uiText.removeBookFromListConfirm
                .replace('{title}', String(book.title || this.uiText.untitledBook))
                .replace('{list}', String(list.name || '')),
            this.uiText.lists,
        );
        if (!confirmed)
            return;

        try {
            await this.api.updateReadingListBook(listId, bookUid, false);
            await this.loadCurrentReadingLists();
            this.expandedReadingLists = {
                ...this.expandedReadingLists,
                [listId]: true,
            };
            this.$root.notify.success(this.uiText.removeBookFromListSuccess);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        }
    }

    async onReadingListsDialogToggle(newValue) {
        this.readingListsDialogVisible = newValue;
        if (!newValue)
            await this.loadCurrentReadingLists();
    }

    cancelCreateProfile() {
        this.showCreateProfileForm = false;
        this.newProfile = this.makeEmptyNew();
        this.newProfilePasswordVisible = false;
    }

    async createProfile() {
        if (this.creatingProfile || !String(this.newProfile.name || '').trim()) return;
        this.creatingProfile = true;
        try {
            await this.api.createUserProfile(this.newProfile);
            this.newProfile = this.makeEmptyNew();
            this.newProfilePasswordVisible = false;
            this.showCreateProfileForm = false;
            await this.loadProfiles();
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        } finally {this.creatingProfile = false;}
    }

    async saveCurrentProfile() {
        if (this.savingProfile || !this.passwordsMatch) return;
        this.savingProfile = true;
        try {
            const profile = {...this.editableProfile};
            // The bot can bind or unbind the chat while this form is open.
            if ((profile.telegramChatId || '') === this.savedTelegramChatId)
                delete profile.telegramChatId;
            await this.api.updateUserProfile(this.currentUserId, profile);
            this.editableProfile.password = '';
            this.passwordConfirmation = '';
            await this.loadProfiles({preserveState: true});
            this.$root.notify.success(this.uiText.profileSaved);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        } finally {this.savingProfile = false;}
    }

    blockActionLabel(profile) {
        return profile.blocked ? 'Разблокировать профиль' : 'Заблокировать профиль';
    }

    async toggleProfileBlocked(profile) {
        if (this.profileBlockPendingId) return;
        this.profileBlockPendingId = profile.id;
        const blocked = !profile.blocked;
        const name = String(profile.name || '');
        try {
            const confirmed = await this.$root.stdDialog.confirm(blocked
                ? `Заблокировать профиль «${name}»? Его сеансы завершатся. Полки и прогресс сохранятся.`
                : `Разблокировать профиль «${name}»? Пользователь сможет войти снова.`, this.blockActionLabel(profile));
            if (!confirmed) return;
            const result = await this.api.setUserProfileBlocked(profile.id, blocked);
            profile.blocked = result.blocked;
            await this.loadProfiles({preserveState:true});
            this.$root.notify.success(result.blocked ? 'Профиль заблокирован' : 'Профиль разблокирован');
        } catch (error) {
            this.$root.stdDialog.alert(error.message, this.uiText.errorTitle);
        } finally {
            this.profileBlockPendingId = '';
        }
    }

    async deleteProfile(item) {
        const confirmed = await this.$root.stdDialog.confirm(
            this.uiText.deleteProfileConfirm.replace('{name}', String(item.name || '')),
            this.uiText.deleteProfileTitle,
        );
        if (!confirmed)
            return;

        try {
            const result = await this.api.deleteUserProfile(item.id);
            if (item.id === this.currentUserId) {
                this.commit('setSettings', {
                    currentUserId: result.nextUserId || '',
                    profileAccessToken: '',
                });
            }
            await this.loadProfiles();
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        }
    }

    async resetPassword(item) {
        const prompt = await this.$root.stdDialog.password(
            this.uiText.resetPasswordPrompt.replace('{name}', String(item.name || '')),
            this.uiText.resetPasswordTitle,
            {
                inputValidator: (value) => (String(value || '') ? true : this.uiText.passwordRequired),
            },
        );
        if (!prompt || prompt === false)
            return;

        try {
            await this.api.updateUserProfile(item.id, {
                password: String(prompt.value || ''),
            });
            this.$root.notify.success(this.uiText.resetPasswordSuccess.replace('{name}', String(item.name || '')));
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.errorTitle);
        }
    }

    otpPolicyLabel(profile) {
        return profile?.otpRequired ? 'Отменить требование OTP' : 'Требовать OTP';
    }

    openOtpAdmin(profile, action) {
        this.closeOtpAdmin();
        this.otpAdminTarget = profile;
        this.otpAdminAction = action;
    }

    closeOtpAdmin() {
        this.otpAdminTarget = null;
        this.otpAdminPassword = this.otpAdminCode = this.otpAdminError = '';
    }

    syncOtpAdminFields(form) {
        if (this.otpAdminBusy) return;
        const fields = new FormData(form);
        this.otpAdminPassword = String(fields.get('password') || '');
        this.otpAdminCode = String(fields.get('otp') || '');
    }

    async confirmOtpAdmin(event) {
        const target = this.otpAdminTarget;
        if (!target || this.otpAdminBusy) return;
        this.syncOtpAdminFields(event.currentTarget);
        const password = this.otpAdminPassword;
        const otp = this.otpAdminCode.trim();
        if (!password || (this.currentProfile.otpEnabled && !otp)) {
            this.otpAdminError = this.currentProfile.otpEnabled ? 'Введите пароль и код администратора.' : 'Введите пароль администратора.';
            return;
        }
        const isReset = this.otpAdminAction === 'reset';
        this.otpAdminBusy = true;
        this.otpAdminError = '';
        try {
            const result = isReset
                ? await this.api.resetUserProfileTotp(target.id, password, otp)
                : await this.api.setUserProfileTotpRequired(target.id, !target.otpRequired, password, otp);
            if (this.otpAdminTarget !== target) return;
            target.otpEnabled = result.otpEnabled === true;
            if (result.otpRequired !== undefined) target.otpRequired = result.otpRequired;
            if (result.opdsAuthEnabled !== undefined) target.opdsAuthEnabled = result.opdsAuthEnabled;
            if (result.opdsEnabled !== undefined) target.opdsEnabled = result.opdsEnabled;
            this.closeOtpAdmin();
            this.$root.notify.success(isReset ? 'Двухфакторная авторизация профиля сброшена' : 'Требование OTP обновлено');
        } catch (failure) {
            if (this.otpAdminTarget === target) this.otpAdminError = failure.message;
        } finally {
            this.otpAdminPassword = this.otpAdminCode = '';
            this.otpAdminBusy = false;
        }
    }

    openAuthPolicy() {
        this.authPolicyError = '';
        this.authPolicyDraft = {...this.config.profileAuthPolicy};
    }

    closeAuthPolicy() {
        this.authPolicyDraft = null;
        this.authPolicyError = this.authPolicyPassword = this.authPolicyCode = '';
    }

    syncAuthPolicyFields(form) {
        if (this.authPolicyBusy) return;
        const fields = new FormData(form);
        this.authPolicyPassword = String(fields.get('password') || '');
        this.authPolicyCode = String(fields.get('otp') || '');
    }

    async saveAuthPolicy(event) {
        if (!this.authPolicyDraft || this.authPolicyBusy) return;
        this.syncAuthPolicyFields(event.currentTarget);
        const password = this.authPolicyPassword;
        const otp = this.authPolicyCode.trim();
        if (!password || (this.currentProfile.otpEnabled && !otp)) {
            this.authPolicyError = this.currentProfile.otpEnabled ? 'Введите пароль и код администратора.' : 'Введите пароль администратора.';
            return;
        }
        const policy = {...this.authPolicyDraft, trustedBrowserDays: Number(this.authPolicyDraft.trustedBrowserDays)};
        if (!Number.isInteger(policy.trustedBrowserDays) || policy.trustedBrowserDays < 1 || policy.trustedBrowserDays > 180) {
            this.authPolicyError = 'Укажите срок доверия от 1 до 180 дней.';
            return;
        }
        this.authPolicyBusy = true;
        this.authPolicyError = '';
        try {
            await this.api.setProfileAuthPolicy(policy, password, otp);
            this.closeAuthPolicy();
            await this.loadProfiles({preserveState:true});
            this.$root.notify.success('Настройки безопасности сохранены');
        } catch (failure) {
            if (this.authPolicyDraft) this.authPolicyError = failure.message;
        } finally {
            this.authPolicyPassword = this.authPolicyCode = '';
            this.authPolicyBusy = false;
        }
    }

    profileGenreBadge(profile) {
        return profileGenreFilter.badge(profile?.genreFilter);
    }

    genreFilterSummary(filter) {
        if (!profileGenreFilter.isActive(filter))
            return 'Без ограничений';
        const modeLabel = filter.mode === 'allow' ? 'Только выбранные' : 'Скрыть выбранные';
        const count = Array.isArray(filter.genres) ? filter.genres.length : 0;
        return `${modeLabel}: ${count}${filter.child ? ' • Детский' : ''}`;
    }

    async ensureGenreTree() {
        if (this.genreTree.length || this.genreTreeLoading)
            return;
        this.genreTreeLoading = true;
        try {
            const result = await this.api.getGenreTree();
            this.genreTree = Array.isArray(result?.genreTree) ? result.genreTree : [];
        } catch (error) {
            if (this.genreFilterTarget)
                this.genreFilterError = error.message || String(error);
        } finally {
            this.genreTreeLoading = false;
        }
    }

    onCreateGenreDetailsToggle(event) {
        if (event?.target?.open)
            this.ensureGenreTree();
    }

    openGenreFilterDialog(profile) {
        this.genreFilterTarget = profile;
        this.genreFilterDraft = profileGenreFilter.normalizeFilter(profile?.genreFilter, {isAdmin: !!profile?.isAdmin});
        this.genreFilterError = '';
        this.ensureGenreTree();
    }

    closeGenreFilterDialog() {
        this.genreFilterTarget = null;
        this.genreFilterDraft = profileGenreFilter.emptyFilter();
        this.genreFilterError = '';
    }

    async saveUserGenreFilter() {
        const target = this.genreFilterTarget;
        if (!target || this.genreFilterBusy)
            return;
        const mode = String(this.genreFilterDraft?.mode || 'none').trim().toLowerCase();
        const genres = profileGenreFilter.normalizeGenresList(this.genreFilterDraft?.genres || []);
        if (mode !== 'none' && !genres.length) {
            this.genreFilterError = 'Выберите хотя бы один жанр для ограничения профиля';
            return;
        }
        this.genreFilterBusy = true;
        this.genreFilterError = '';
        try {
            const payload = mode === 'none'
                ? profileGenreFilter.emptyFilter()
                : {mode, genres, child: this.genreFilterDraft?.child === true};
            const result = await this.api.setUserGenreFilter(target.id, payload);
            if (result?.user?.genreFilter)
                target.genreFilter = result.user.genreFilter;
            this.closeGenreFilterDialog();
            await this.loadProfiles({preserveState: true});
            this.$root.notify.success('Ограничение жанров сохранено');
        } catch (error) {
            if (this.genreFilterTarget === target)
                this.genreFilterError = error.message || String(error);
        } finally {
            this.genreFilterBusy = false;
        }
    }

    async saveGenrePreset(preset) {
        if (this.genrePresetBusy)
            return;
        this.genrePresetBusy = true;
        try {
            const result = await this.api.saveGenreFilterPreset(preset);
            if (Array.isArray(result?.genreFilterPresets))
                this.commit('setConfig', {...this.config, genreFilterPresets: result.genreFilterPresets});
            this.$root.notify.success('Пресет сохранён');
        } catch (error) {
            this.$root.stdDialog.alert(error.message, this.uiText.errorTitle);
        } finally {
            this.genrePresetBusy = false;
        }
    }

    async deleteGenrePreset(preset) {
        if (this.genrePresetBusy || !preset?.id)
            return;
        const confirmed = await this.$root.stdDialog.confirm(
            `Удалить пресет «${String(preset.name || '')}»?`,
            'Удаление пресета',
        );
        if (!confirmed)
            return;
        this.genrePresetBusy = true;
        try {
            const result = await this.api.deleteGenreFilterPreset(preset.id);
            if (Array.isArray(result?.genreFilterPresets))
                this.commit('setConfig', {...this.config, genreFilterPresets: result.genreFilterPresets});
            this.$root.notify.success('Пресет удалён');
        } catch (error) {
            this.$root.stdDialog.alert(error.message, this.uiText.errorTitle);
        } finally {
            this.genrePresetBusy = false;
        }
    }

    async selectProfile(item) {
        if (this.config.profileAuthorized) {
            try {
                await this.api.logoutUserProfile();
            } catch (e) {
                // Ignore stale profile session cleanup errors while switching profiles.
            }
        }

        this.commit('setSettings', {
            currentUserId: item.id,
            profileAccessToken: '',
        });
        await this.refreshConfig();

        if (item.requiresLogin) {
            try {
                await this.api.showProfileLoginDialog(item.login || '');
            } catch (e) {
                this.$root.stdDialog.alert(e.message, 'Ошибка');
            }
        }

        await this.loadProfiles();
    }

    async loginCurrentProfile(item) {
        try {
            await this.api.showProfileLoginDialog(item.login || '');
            await this.loadProfiles();
        } catch (e) {
            if (e.message !== 'Вход в профиль отменён')
                this.$root.stdDialog.alert(e.message, 'Ошибка');
        }
    }

    async loginOtherProfile() {
        try {
            await this.api.showProfileLoginDialog('');
            await this.loadProfiles();
        } catch (e) {
            if (e.message !== 'Вход в профиль отменён')
                this.$root.stdDialog.alert(e.message, 'Ошибка');
        }
    }

    opdsUrl(userId) {
        const root = this.config.opdsRoot || '/opds';
        return `${window.location.origin}${root}?user=${encodeURIComponent(userId)}`;
    }
}

export default vueComponent(UserProfilesDialog);
</script>

<style scoped>
.dialog-box {
    width: min(760px, 92vw);
    max-height: min(82vh, 860px);
    padding: 10px 12px 12px;
    overflow-y: auto;
    overflow-x: hidden;
}

.dialog-header {
    justify-content: space-between;
}

.profiles-dialog--new {max-height: none; overflow: visible;}
.profile-form-intro {color: var(--app-muted); line-height: 1.6; margin: 0 0 20px; font-size: 13px;}
.profile-name-field, .profile-create-extra, .profile-create-genre {grid-column: 1 / -1;}
.profile-create-extra, .profile-create-genre {border: 1px solid var(--app-border); border-radius: 12px; overflow: hidden; margin-top: 6px;}
.profile-create-extra summary, .profile-create-genre summary {display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 14px 16px; cursor: pointer; list-style: none; font-size: 13px;}
.profile-create-extra summary::-webkit-details-marker, .profile-create-genre summary::-webkit-details-marker {display: none;}
.profile-create-extra summary small, .profile-create-genre summary small {display: block; margin-top: 4px; color: var(--app-muted); font-size: 11px;}
.profile-create-extra[open] summary, .profile-create-genre[open] summary {border-bottom: 1px solid var(--app-border);}
.profile-create-extra[open] summary .q-icon, .profile-create-genre[open] summary .q-icon {transform: rotate(180deg);}
.profile-create-extra summary:focus-visible, .profile-create-genre summary:focus-visible {outline: 2px solid var(--app-primary); outline-offset: -3px; border-radius: 10px;}
.profile-create-extra .profile-grid, .profile-create-genre__body {padding: 16px;}
.profile-avatar {display: inline-grid; place-items: center; width: 32px; height: 32px; border-radius: 10px; flex-shrink: 0; background: var(--app-surface-2); color: var(--app-primary); font-size: 13px;}
.profiles-dialog--new .profile-card:not(.profile-card--current) {padding: 12px 14px;}
.profiles-dialog--new .profile-card--current {border-color: var(--app-primary);}
.profiles-dialog--new .profile-head {margin-bottom: 0; min-height: 36px; flex-direction: row;}
.profiles-dialog--new .profile-card--current .profile-head {margin-bottom: 14px;}
.profiles-dialog--new .profile-name {display: flex; align-items: center; flex-wrap: wrap; gap: 6px; font-size: 13px;}
.profiles-dialog--new .profile-name strong {overflow-wrap: anywhere; font-weight: 600;}
.profiles-dialog--new .profile-name > span:not(.profile-avatar) {margin-left: 0; font-size: 10px; font-weight: 500;}
.profiles-dialog--new .profile-actions .q-btn {font-size: 12px; min-height: 32px;}
.profiles-dialog--new .profile-actions .q-btn--outline {padding: 0 10px; border-radius: 9px;}
.profiles-dialog--new .profile-actions {width: auto;}
.profiles-dialog--new .profile-tabs {gap: 4px; border-bottom: 1px solid var(--app-border); padding-bottom: 10px;}
.profiles-dialog--new .profile-tab-btn {border: 0; border-radius: 9px; font-size: 12px; padding: 8px 12px;}
@media (max-width: 599px) {
    .profiles-dialog--new .profile-head {flex-wrap: wrap; align-items: flex-start; gap: 10px;}
    .profiles-dialog--new .profile-actions {margin-left: auto;}
    .profile-create-extra .profile-grid {padding: 12px;}
}

.profiles-title {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px 12px;
    margin: 0 0 10px;
    font-size: 15px;
    font-weight: 700;
}

.profiles-dialog--new .profiles-title {font-weight: 550;}

.create-grid,
.profile-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    align-items: center;
    min-width: 0;
}

.create-grid :deep(.q-toggle),
.profile-grid :deep(.q-toggle),
.profile-submit {
    grid-column: span 2;
}

.profile-submit-row {
    grid-column: 1 / -1;
    display: flex;
    justify-content: flex-end;
    gap: 8px;
}

.profile-settings {
    display: grid;
    gap: 10px;
    min-width: 0;
}

.profile-settings-section {
    display: grid;
    gap: 8px;
    min-width: 0;
    padding: 12px;
    border: 1px solid var(--app-border);
    border-radius: 12px;
    background: rgba(15, 159, 143, 0.035);
}

.profile-settings-section > :deep(h3) {
    margin: 0;
    font-size: 14px;
    line-height: 1.4;
    font-weight: 600;
}

.profile-settings-fields {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    align-items: start;
    gap: 8px 12px;
}

.profile-format-hint {
    color: var(--app-muted);
    font-size: 12px;
    line-height: 1.5;
}

@media (max-width: 600px) {
    .profile-settings-fields {
        grid-template-columns: minmax(0, 1fr);
    }
}

.profile-toggle {
    padding-top: 2px;
}

.profiles-box {
    display: flex;
    flex-direction: column;
    gap: 10px;
}

.profile-card {
    border: 1px solid var(--app-border);
    border-radius: 14px;
    background: var(--app-surface);
    padding: 14px;
}

.profile-head {
    display: flex;
    justify-content: space-between;
    gap: 10px;
    align-items: center;
    margin-bottom: 10px;
    min-width: 0;
}

.profile-name {
    font-weight: 700;
    min-width: 0;
    overflow-wrap: anywhere;
}

.profile-actions {
    display: flex;
    gap: 4px;
    flex-wrap: wrap;
    justify-content: flex-end;
    flex-shrink: 0;
}

.current-badge,
.pending-badge,
.lock-badge,
.admin-badge,
.child-badge,
.restricted-badge,
.reading-badge {
    margin-left: 8px;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 700;
}

.child-badge {
    background: rgba(15, 159, 143, 0.16);
    color: var(--app-link);
}

.restricted-badge {
    background: rgba(201, 140, 0, 0.16);
    color: #b77b00;
}

.current-badge {
    background: rgba(15, 159, 143, 0.1);
    color: var(--app-link);
}

.admin-badge {
    background: rgba(201, 140, 0, 0.14);
    color: #c98c00;
}

.pending-badge {
    background: rgba(201, 140, 0, 0.14);
    color: #c98c00;
}

.lock-badge {
    background: rgba(31, 111, 191, 0.1);
    color: #1f6fbf;
}

.reading-badge {
    background: rgba(15, 159, 143, 0.12);
    color: var(--app-link);
}

.profile-body {
    margin-bottom: 8px;
}

.profile-backup-panel {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    margin-bottom: 12px;
    padding: 10px 12px;
    border: 1px solid var(--app-border);
    border-radius: 12px;
    background: color-mix(in srgb, var(--app-surface) 86%, var(--app-surface-2) 14%);
}

.profile-backup-copy {
    min-width: 220px;
    flex: 1 1 260px;
}

.profile-backup-title {
    font-weight: 800;
}

.profile-backup-hint {
    margin-top: 3px;
    color: var(--app-muted);
    font-size: 12px;
    line-height: 1.35;
}

.profile-backup-actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    justify-content: flex-end;
}

.profile-tabs {
    display: flex;
    gap: 8px;
    margin-top: 12px;
    margin-bottom: 12px;
    flex-wrap: wrap;
}

.profile-tab-btn {
    padding: 8px 12px;
    border: 1px solid var(--app-border);
    border-radius: 999px;
    background: var(--app-surface);
    color: var(--app-text);
    font: inherit;
    font-weight: 700;
    cursor: pointer;
}

.profile-tab-btn.is-active {
    background: rgba(15, 159, 143, 0.10);
    border-color: rgba(15, 159, 143, 0.32);
    color: var(--app-link);
}

.reading-progress-box {
    min-width: 0;
}

.reading-progress-list {
    display: flex;
    flex-direction: column;
    gap: 10px;
}

.reading-progress-item {
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--app-surface);
    border: 1px solid var(--app-border);
}

.profile-reading-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 16px;
}

.profile-reading-copy {
    flex: 1 1 250px;
    min-width: 0;
}

.profile-reading-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 1px 10px;
    overflow-wrap: anywhere;
}

.profile-reading-meta span + span {
    padding-left: 9px;
    border-left: 1px solid var(--app-border);
}

.reading-progress-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
}

.reading-progress-book {
    font-weight: 700;
    overflow-wrap: anywhere;
}

.reading-progress-percent {
    flex-shrink: 0;
    font-size: 12px;
    font-weight: 700;
    color: var(--app-link);
}

.reading-progress-meta {
    margin-top: 4px;
    font-size: 12px;
    color: var(--app-muted);
}

.reading-progress-bar {
    height: 6px;
    margin-top: 8px;
    border-radius: 999px;
    background: rgba(15, 159, 143, 0.12);
    overflow: hidden;
}

.reading-progress-bar-fill {
    height: 100%;
    border-radius: inherit;
    background: linear-gradient(90deg, #0f9f8f, #53d8c6);
}

.reading-progress-actions {
    display: flex;
    justify-content: flex-end;
    margin-top: 8px;
    flex-wrap: wrap;
    gap: 6px;
}

.profile-reading-actions {
    flex: 0 1 auto;
    margin: 0 0 0 auto;
}

.profile-list-toolbar {
    margin: 0 0 10px;
}

.profile-list-preview {
    margin-top: 10px;
    border-top: 1px solid var(--app-border);
}

.profile-list-preview-item {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 12px;
    padding: 7px 0;
}

.profile-list-preview-item + .profile-list-preview-item {
    border-top: 1px solid var(--app-border);
}

.profile-list-preview-item:last-child {padding-bottom: 0;}
.profile-list-preview-main {flex: 1 1 180px; min-width: 0;}

.profile-list-preview-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-left: auto;
    font-size: 12px;
}

.profile-list-preview-title {
    font-size: 13px;
    font-weight: 700;
    color: var(--app-text);
    overflow-wrap: anywhere;
}

.profile-list-preview-meta {
    font-size: 12px;
    color: var(--app-muted);
    overflow-wrap: anywhere;
}

@media (max-width: 520px) {
    .profile-list-actions {flex-wrap: nowrap; gap: 2px;}
    .profile-list-compact-action {min-width: 36px; min-height: 36px;}
    .profile-list-compact-action :deep(.block) {display: none !important;}
    .profile-list-compact-action :deep(.q-icon) {margin: 0;}
}

.reading-empty {
    font-size: 13px;
    color: var(--app-muted);
}

.profile-locked {
    padding: 10px 12px;
    border-radius: 12px;
    background: rgba(31, 111, 191, 0.08);
    color: var(--app-text);
}

.admin-note {
    margin-bottom: 12px;
    padding: 12px 14px;
    border-radius: 12px;
    background: rgba(201, 140, 0, 0.12);
    color: var(--app-text);
}

.profile-session-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    max-width: 100%;
}

.profile-session-actions :deep(.q-btn),
.profile-auth-policy :deep(.q-btn) {
    min-height: 36px;
    margin: 0;
    padding: 4px 10px;
    font-size: 12px;
}

@media (max-width: 520px) {
    .profiles-title {
        font-size: 14px;
    }

    .profile-session-actions :deep(.q-icon) {
        display: none;
    }
}

.opds-link {
    margin-top: 10px;
    font-size: 12px;
    color: var(--app-muted);
    word-break: break-all;
}

.opds-link-hint {
    margin-top: 4px;
    color: var(--app-text);
    word-break: normal;
}

.state-box {
    padding: 18px 8px;
}

.profile-otp-reset {width: min(460px, 100%); background: var(--app-surface); color: var(--app-text);}
.profile-otp-reset h2 {font-size: 19px; line-height: 1.4; margin: 0 0 10px;}
.profile-otp-reset p {margin: 0; overflow-wrap: anywhere;}
.profile-otp-reset__fields {display: grid; gap: 12px;}
.profile-genre-dialog {width: min(620px, 94vw); max-width: 94vw; background: var(--app-surface); color: var(--app-text);}
.profile-genre-dialog h2 {font-size: 19px; line-height: 1.4; margin: 0; overflow-wrap: anywhere;}
.profile-genre-dialog__body {padding-top: 0;}
.profile-auth-policy {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 10px;
    align-items: center;
    padding: 8px 10px;
    margin-bottom: 10px;
    border: 1px solid var(--app-border);
    border-radius: 12px;
    font-size: 13px;
    line-height: 1.35;
}
.profile-auth-policy p {margin: 2px 0 0; color: var(--app-muted); font-size: 12px;}

@media (max-width: 820px) {
    .create-grid,
    .profile-grid {
        grid-template-columns: 1fr;
    }

    .create-grid :deep(.q-toggle),
    .profile-grid :deep(.q-toggle),
    .profile-submit {
        grid-column: span 1;
    }

    .profile-head {
        flex-direction: column;
        align-items: flex-start;
    }

    .profile-actions {
        width: 100%;
        justify-content: flex-start;
    }
}
</style>
