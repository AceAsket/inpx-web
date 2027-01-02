<template>
    <scan-reader v-if="scanDocument && readerActive" :key="scanDocument.key"
        :book="scanDocument.book" :uid="scanDocument.uid" :api="$root.api"
        :user-id="scanDocument.userId" :config="config" :initial-state="scanDocument.state" @back="goBack" />
    <div
        v-else
        ref="page"
        class="reader-page"
        :class="[readerThemeClass, readerBackgroundClass, {'reader-page--immersive': readerChromeHidden}]"
        :style="readerThemeStyle"
    >
        <div
            v-show="!readerChromeHidden"
            class="reader-toolbar"
            :class="{'reader-toolbar--home': !bookUid && !isStandaloneMode}"
        >
            <div class="reader-toolbar-main">
                <q-btn
                    flat
                    no-caps
                    :icon="readerNoteReturnPoint ? 'la la-undo-alt' : 'la la-arrow-left'"
                    class="reader-back-btn"
                    :class="{'reader-back-btn--note-return': readerNoteReturnPoint}"
                    :aria-label="readerNoteReturnPoint ? uiText.noteReturn : uiText.back"
                    :data-testid="readerNoteReturnPoint ? 'reader-note-return' : null"
                    :label="isCompactLayout ? '' : (readerNoteReturnPoint ? uiText.noteReturn : uiText.back)"
                    @click="goBack"
                />

                <div class="reader-book-meta">
                    <div
                        class="reader-book-title"
                        :class="{'is-expanded': isCompactLayout && readerMetaExpanded}"
                        @click="toggleReaderMeta"
                    >
                        {{ readerHeaderTitle }}
                    </div>
                    <div
                        v-if="readerHeaderSubtitle"
                        class="reader-book-author"
                        :class="{'is-expanded': isCompactLayout && readerMetaExpanded}"
                        @click="toggleReaderMeta"
                    >
                        {{ readerHeaderSubtitle }}
                    </div>
                    <div
                        v-if="bookUid && !isCompactLayout"
                        class="reader-book-progress"
                        :class="{'is-clickable': hasReaderPlaces}"
                        @click="hasReaderPlaces && openPlacesDialog(defaultPlacesTab)"
                    >
                        {{ readerProgressLabel }}<span v-if="readerPageMeta"> | {{ readerPageMeta }}</span><span v-if="readerSectionMeta"> &middot; {{ readerSectionMeta }}</span>
                    </div>
                </div>

                <slot name="source-actions" />
                <button
                    v-if="bookUid && !isStandaloneMode"
                    type="button"
                    class="reader-profile-chip"
                    :class="readerProfileChipClass"
                    @click="handleReaderProfileChipClick"
                >
                    <q-icon :name="readerProfileChipIcon" />
                    <span>{{ readerProfileChipLabel }}</span>
                </button>

                <div v-if="bookUid || isStandaloneMode" class="reader-toolbar-quick-actions">
                    <q-btn
                        v-if="hasPrevSection"
                        flat
                        dense
                        round
                        icon="la la-angle-left"
                        class="reader-icon-btn"
                        @click="jumpToAdjacentSection(-1)"
                    />
                    <q-btn
                        v-if="hasContentsMenu"
                        flat
                        dense
                        round
                        icon="la la-list"
                        class="reader-icon-btn"
                        @click="toggleContentsDialog"
                    />
                    <q-btn
                        v-if="isPagedMode"
                        flat
                        dense
                        round
                        icon="la la-search"
                        class="reader-icon-btn"
                        :class="{'is-active': searchDialogOpen}"
                        @click="toggleSearchDialog"
                    />
                    <q-btn
                        flat
                        dense
                        round
                        icon="la la-bookmark"
                        class="reader-icon-btn"
                        @click="addCurrentBookmark"
                    />
                    <q-btn
                        flat
                        dense
                        round
                        :icon="isBookMarkedRead ? 'la la-undo' : 'la la-check-circle'"
                        :aria-label="isBookMarkedRead ? 'Снять отметку о прочтении' : 'Отметить прочитанной'"
                        :disable="!!markingReadPromise"
                        class="reader-icon-btn"
                        @click="toggleCurrentBookRead"
                    />
                    <q-btn
                        flat
                        dense
                        round
                        class="reader-icon-btn"
                        @click="toggleFullscreen"
                    >
                        <q-icon
                            :name="fullscreenActive ? 'la la-compress-arrows-alt' : 'la la-expand-arrows-alt'"
                            :class="fullscreenActive ? 'la-compress-arrows-alt' : 'la-expand-arrows-alt'"
                        />
                    </q-btn>
                    <q-btn
                        flat
                        dense
                        round
                        icon="la la-question-circle"
                        class="reader-icon-btn"
                        @click="toggleHelpDialog"
                    />
                    <q-btn
                        v-if="canUseReaderAudio"
                        flat dense round icon="la la-headphones" class="reader-icon-btn"
                        aria-label="Озвучка книги" title="Озвучка книги"
                        :disable="loading || !readerHtml"
                        @click="openReaderAudio"
                    />
                    <q-btn
                        flat
                        dense
                        round
                        class="reader-icon-btn"
                        :class="{'is-active': controlsOpen}"
                        @click="toggleControls"
                    >
                        <q-icon name="la la-sliders-h" class="la-sliders-h" />
                    </q-btn>
                    <q-btn
                        v-if="hasNextSection"
                        flat
                        dense
                        round
                        icon="la la-angle-right"
                        class="reader-icon-btn"
                        @click="jumpToAdjacentSection(1)"
                    />
                </div>
            </div>

            <div
                v-show="(bookUid || isStandaloneMode) && showToolbarActions"
                ref="readerToolbarActions"
                class="reader-toolbar-actions"
                :class="{
                    'reader-toolbar-actions--mobile-sheet': isCompactLayout,
                }"
            >
                <input
                    ref="readerBackgroundInput"
                    class="reader-background-input"
                    type="file"
                    accept="image/png,image/jpeg,image/gif,image/webp"
                    @change="handleReaderBackgroundUpload"
                />

                <div class="reader-controls-header">
                    <div class="reader-controls-tabs">
                        <q-btn flat dense no-caps :class="{'is-active': readerControlsTab === 'text'}" @click="setReaderControlsTab('text')">{{ uiText.controlsText }}</q-btn>
                        <q-btn flat dense no-caps :class="{'is-active': readerControlsTab === 'page'}" @click="setReaderControlsTab('page')">{{ uiText.controlsPage }}</q-btn>
                        <q-btn flat dense no-caps :class="{'is-active': readerControlsTab === 'background'}" @click="setReaderControlsTab('background')">{{ uiText.controlsBackground }}</q-btn>
                        <q-btn flat dense no-caps :class="{'is-active': readerControlsTab === 'status'}" @click="setReaderControlsTab('status')">{{ uiText.controlsStatus }}</q-btn>
                    </div>

                    <div class="reader-controls-state">
                        <q-btn
                            v-if="readerSettingsReflowPending"
                            flat
                            dense
                            no-caps
                            icon="la la-sync-alt"
                            class="reader-rebuild-btn"
                            :disable="layoutRefreshing || isPagedBuildPending"
                            @click="applyPendingReaderSettingsReflow"
                        >
                            {{ uiText.rebuildPages }}
                        </q-btn>
                        <div class="reader-progress-text">
                            {{ displayProgressPercent }}%<span v-if="showDisplayPagedPageCounter"> | {{ displayCurrentPage }}/{{ displayTotalPages }}</span>
                        </div>
                    </div>
                </div>

                <div class="reader-controls-body">
                    <template v-if="readerControlsTab === 'text'">
                        <section class="reader-controls-group reader-controls-group--mode">
                            <div class="reader-controls-group-title">{{ uiText.controlsView }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsTheme }}</div>
                                <div class="reader-theme-switch reader-theme-switch--themes">
                                    <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'dark'}" @click="setTheme('dark')">{{ uiText.themeDark }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'oled'}" @click="setTheme('oled')">{{ uiText.themeOled }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'warm-dark'}" @click="setTheme('warm-dark')">{{ uiText.themeWarmDark }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'sepia'}" @click="setTheme('sepia')">{{ uiText.themeSepia }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'light'}" @click="setTheme('light')">{{ uiText.themeLight }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'eink'}" @click="setTheme('eink')">{{ uiText.themeEink }}</q-btn>
                                </div>
                                <q-toggle
                                    :model-value="readerFollowAppTheme"
                                    dense
                                    size="sm"
                                    class="reader-follow-theme-toggle"
                                    :label="uiText.controlsFollowAppTheme"
                                    @update:model-value="setFollowAppTheme"
                                />
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsFont }}</div>
                                <q-select
                                    :model-value="selectedFontFamily"
                                    :options="fontFamilyOptions"
                                    class="reader-font-select"
                                    behavior="menu"
                                    :dark="isDarkReaderTheme"
                                    popup-content-class="reader-font-menu"
                                    :popup-content-style="readerDialogStyle"
                                    borderless
                                    dense
                                    options-dense
                                    emit-value
                                    map-options
                                    dropdown-icon="la la-angle-down"
                                    @update:model-value="setFontFamily"
                                />
                            </div>
                        </section>

                        <section class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsTypography }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsFontSize }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeFontSize(-1)" />
                                    <div class="reader-stepper-value">{{ activePreferences.fontSize }}px</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeFontSize(1)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsLineHeight }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeLineHeight(-0.05)" />
                                    <div class="reader-stepper-value">{{ activePreferences.lineHeight.toFixed(2) }}</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeLineHeight(0.05)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsTextShadow }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.textShadow}" @click="setTextShadow(true)">{{ uiText.textShadowOn }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.textShadow}" @click="setTextShadow(false)">{{ uiText.textShadowOff }}</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">Выравнивание</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.textAlign !== 'left'}" @click="setTextAlign('justify')">По ширине</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.textAlign === 'left'}" @click="setTextAlign('left')">По левому</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">Переносы слов</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': !!activePreferences.hyphens}" @click="setHyphens(true)">Вкл</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.hyphens}" @click="setHyphens(false)">Выкл</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">Межбуквенный интервал</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeLetterSpacing(-0.01)" />
                                    <div class="reader-stepper-value">{{ formatSignedEm(activePreferences.letterSpacing) }}</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeLetterSpacing(0.01)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">Красная строка</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeParagraphIndent(-0.5)" />
                                    <div class="reader-stepper-value">{{ Number(activePreferences.paragraphIndent || 0).toFixed(1) }}em</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeParagraphIndent(0.5)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">Отступ абзацев</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeParagraphSpacing(-0.1)" />
                                    <div class="reader-stepper-value">{{ Number(activePreferences.paragraphSpacing != null ? activePreferences.paragraphSpacing : 0.8).toFixed(2) }}em</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeParagraphSpacing(0.1)" />
                                </div>
                            </div>
                        </section>

                        <section class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsWidth }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsTextWidth }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-compress" @click="changeContentWidth(-40)" />
                                    <div class="reader-stepper-value">{{ activePreferences.contentWidth }}px</div>
                                    <q-btn flat dense round icon="la la-expand" @click="changeContentWidth(40)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsTextWidthMode }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.contentWidthMode !== 'viewport'}" @click="setContentWidthMode('fixed')">{{ uiText.widthFixed }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.contentWidthMode === 'viewport'}" @click="setContentWidthMode('viewport')">{{ uiText.widthViewport }}</q-btn>
                                </div>
                            </div>
                        </section>

                        <section v-if="effectiveReaderTheme === 'eink' && !readerFollowAppTheme" class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsInk }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.einkContrast }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeEinkContrast(-4)" />
                                    <div class="reader-stepper-value">{{ activePreferences.einkContrast }}%</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeEinkContrast(4)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.einkPaper }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeEinkPaperTone(-2)" />
                                    <div class="reader-stepper-value">{{ activePreferences.einkPaperTone }}%</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeEinkPaperTone(2)" />
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.einkInk }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-minus" @click="changeEinkInkTone(2)" />
                                    <div class="reader-stepper-value">{{ 100 - activePreferences.einkInkTone }}%</div>
                                    <q-btn flat dense round icon="la la-plus" @click="changeEinkInkTone(-2)" />
                                </div>
                            </div>
                        </section>

                        <section class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsReset }}</div>
                            <div class="reader-reset-control">
                                <q-btn
                                    flat
                                    dense
                                    no-caps
                                    icon="la la-undo"
                                    @click="resetReaderAppearance"
                                >
                                    {{ uiText.resetReaderAppearance }}
                                </q-btn>
                                <div class="reader-control-hint">{{ uiText.resetReaderAppearanceHint }}</div>
                            </div>
                        </section>
                    </template>

                    <template v-else-if="readerControlsTab === 'page'">
                        <section class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsMode }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsReadMode }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.readMode === 'scroll'}" @click="setReadMode('scroll')">{{ uiText.readModeScroll }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.readMode === 'paged'}" @click="setReadMode('paged')">{{ uiText.readModePages }}</q-btn>
                                </div>
                            </div>

                            <template v-if="activePreferences.readMode === 'paged'">
                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.controlsPageFlow }}</div>
                                    <div class="reader-theme-switch">
                                        <q-btn flat dense no-caps :class="{'is-active': activePreferences.pagedDirection === 'vertical'}" @click="setPagedDirection('vertical')">{{ uiText.directionVertical }}</q-btn>
                                        <q-btn flat dense no-caps :class="{'is-active': activePreferences.pagedDirection === 'horizontal'}" @click="setPagedDirection('horizontal')">{{ uiText.directionHorizontal }}</q-btn>
                                    </div>
                                </div>

                                <div v-if="!isCompactLayout" class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.controlsSpread }}</div>
                                    <div class="reader-theme-switch">
                                        <q-btn flat dense no-caps :class="{'is-active': activePreferences.pagedSpreadMode !== 'dual'}" @click="setPagedSpreadMode('single')">{{ uiText.spreadSingle }}</q-btn>
                                        <q-btn flat dense no-caps :class="{'is-active': activePreferences.pagedSpreadMode === 'dual'}" @click="setPagedSpreadMode('dual')">{{ uiText.spreadDual }}</q-btn>
                                    </div>
                                </div>

                                <q-toggle :model-value="showPageFootnotes" :label="uiText.pageFootnotes" @update:model-value="setPageFootnotes" />
                            </template>
                        </section>

                        <section v-if="activePreferences.readMode === 'paged'" class="reader-controls-group reader-controls-group--spacing">
                            <div class="reader-controls-group-title">{{ uiText.controlsSpacing }}</div>

                            <div v-if="activePreferences.pagedSpreadMode === 'dual' && !isCompactLayout" class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.pageGap }}</div>
                                <div class="reader-stepper">
                                    <q-btn flat dense round icon="la la-compress-arrows-alt" @click="changeDualPageGap(-8)" />
                                    <div class="reader-stepper-value">{{ dualPageGap }}px</div>
                                    <q-btn flat dense round icon="la la-expand-arrows-alt" @click="changeDualPageGap(8)" />
                                </div>
                            </div>

                            <div v-if="isCompactLayout" class="reader-mobile-spacing-control">
                                <div class="reader-mobile-spacing-stepper">
                                    <div class="reader-mobile-spacing-active">{{ activeMobileSpacingControl.label }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changeMobileSpacingControl(-4)" />
                                        <div class="reader-stepper-value">{{ activeMobileSpacingControl.value }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changeMobileSpacingControl(4)" />
                                    </div>
                                </div>

                                <div class="reader-mobile-spacing-targets">
                                    <button
                                        v-for="item in mobileSpacingControls"
                                        :key="item.key"
                                        type="button"
                                        class="reader-mobile-spacing-target"
                                        :class="{'is-active': item.key === mobileSpacingControl}"
                                        @click="setMobileSpacingControl(item.key)"
                                    >
                                        <span>{{ item.label }}</span>
                                        <strong>{{ item.value }}px</strong>
                                    </button>
                                </div>
                            </div>

                            <div v-else class="reader-spacing-grid">
                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.pagePaddingTop }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changePagePadding('top', -4)" />
                                        <div class="reader-stepper-value">{{ pagePaddingTop }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changePagePadding('top', 4)" />
                                    </div>
                                </div>

                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.pagePaddingBottom }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changePagePadding('bottom', -4)" />
                                        <div class="reader-stepper-value">{{ pagePaddingBottom }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changePagePadding('bottom', 4)" />
                                    </div>
                                </div>

                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.pagePaddingLeft }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changePagePadding('left', -4)" />
                                        <div class="reader-stepper-value">{{ pagePaddingLeft }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changePagePadding('left', 4)" />
                                    </div>
                                </div>

                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.pagePaddingRight }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changePagePadding('right', -4)" />
                                        <div class="reader-stepper-value">{{ pagePaddingRight }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changePagePadding('right', 4)" />
                                    </div>
                                </div>

                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.pageOuterGapTop }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changePageOuterGap('top', -4)" />
                                        <div class="reader-stepper-value">{{ pageOuterGapTop }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changePageOuterGap('top', 4)" />
                                    </div>
                                </div>

                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.pageOuterGapBottom }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changePageOuterGap('bottom', -4)" />
                                        <div class="reader-stepper-value">{{ pageOuterGapBottom }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changePageOuterGap('bottom', 4)" />
                                    </div>
                                </div>
                            </div>
                        </section>

                        <section v-if="activePreferences.readMode === 'paged'" class="reader-controls-group reader-controls-group--animation">
                            <div class="reader-controls-group-title">{{ uiText.controlsAnimation }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsAnimationType }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.pageAnimation === 'none'}" @click="setPageAnimation('none')">{{ uiText.animationNone }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.pageAnimation === 'soft'}" @click="setPageAnimation('soft')">{{ uiText.animationSoft }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.pageAnimation === 'slide'}" @click="setPageAnimation('slide')">{{ uiText.animationSlide }}</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsAnimationSpeed }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.pageAnimationSpeed === 'fast'}" @click="setPageAnimationSpeed('fast')">{{ uiText.speedFast }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.pageAnimationSpeed === 'normal'}" @click="setPageAnimationSpeed('normal')">{{ uiText.speedNormal }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.pageAnimationSpeed === 'slow'}" @click="setPageAnimationSpeed('slow')">{{ uiText.speedSlow }}</q-btn>
                                </div>
                            </div>
                        </section>
                    </template>

                    <template v-else-if="readerControlsTab === 'background'">
                        <section class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsBackgroundImage }}</div>
                            <div class="reader-background-control">
                                <q-btn flat dense no-caps icon="la la-image" @click="openReaderBackgroundPicker">{{ uiText.backgroundUpload }}</q-btn>
                                <q-btn v-if="preferences.backgroundImage" flat dense no-caps icon="la la-times" @click="clearReaderBackground">{{ uiText.backgroundClear }}</q-btn>
                            </div>
                        </section>

                        <section v-if="preferences.backgroundImage" class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsBackgroundLayers }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsPages }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.backgroundTransparentPages}" @click="setBackgroundTransparency('backgroundTransparentPages', false)">{{ uiText.backgroundPagesSolid }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.backgroundTransparentPages}" @click="setBackgroundTransparency('backgroundTransparentPages', true)">{{ uiText.backgroundPagesTransparent }}</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsStatusBar }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.backgroundTransparentStatus}" @click="setBackgroundTransparency('backgroundTransparentStatus', false)">{{ uiText.backgroundStatusSolid }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.backgroundTransparentStatus}" @click="setBackgroundTransparency('backgroundTransparentStatus', true)">{{ uiText.backgroundStatusTransparent }}</q-btn>
                                </div>
                            </div>
                        </section>
                    </template>

                    <template v-else-if="readerControlsTab === 'status'">
                        <section class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsStatusField }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsStatusVisibility }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.showStatusBar}" @click="setStatusBarVisible(true)">{{ uiText.statusBarOn }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.showStatusBar}" @click="setStatusBarVisible(false)">{{ uiText.statusBarOff }}</q-btn>
                                </div>
                            </div>

                            <template v-if="activePreferences.showStatusBar">
                                <div class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.statusSize }}</div>
                                    <div class="reader-stepper">
                                        <q-btn flat dense round icon="la la-minus" @click="changeStatusBarSize(-1)" />
                                        <div class="reader-stepper-value">{{ statusBarSize }}px</div>
                                        <q-btn flat dense round icon="la la-plus" @click="changeStatusBarSize(1)" />
                                    </div>
                                </div>

                                <div v-if="!isCompactLayout" class="reader-control-field">
                                    <div class="reader-control-label">{{ uiText.controlsStatusPosition }}</div>
                                    <div class="reader-theme-switch">
                                        <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarAlign !== 'edge'}" @click="setStatusBarAlign('center')">{{ uiText.statusAlignCenter }}</q-btn>
                                        <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarAlign === 'edge'}" @click="setStatusBarAlign('edge')">{{ uiText.statusAlignEdge }}</q-btn>
                                    </div>
                                </div>
                            </template>
                        </section>

                        <section v-if="activePreferences.showStatusBar" class="reader-controls-group">
                            <div class="reader-controls-group-title">{{ uiText.controlsStatusContent }}</div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsClock }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarClock}" @click="setStatusBarOption('statusBarClock', true)">{{ uiText.statusClockOn }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.statusBarClock}" @click="setStatusBarOption('statusBarClock', false)">{{ uiText.statusClockOff }}</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsProgressBar }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarProgressBar}" @click="setStatusBarOption('statusBarProgressBar', true)">{{ uiText.statusProgressOn }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.statusBarProgressBar}" @click="setStatusBarOption('statusBarProgressBar', false)">{{ uiText.statusProgressOff }}</q-btn>
                                </div>
                            </div>

                            <div v-if="activePreferences.statusBarProgressBar" class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsProgressPosition }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarProgressPosition !== 'side'}" @click="setStatusBarProgressPosition('bottom')">{{ uiText.statusProgressBottom }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarProgressPosition === 'side'}" @click="setStatusBarProgressPosition('side')">{{ uiText.statusProgressSide }}</q-btn>
                                </div>
                            </div>

                            <div class="reader-control-field">
                                <div class="reader-control-label">{{ uiText.controlsRemaining }}</div>
                                <div class="reader-theme-switch">
                                    <q-btn flat dense no-caps :class="{'is-active': activePreferences.statusBarRemaining}" @click="setStatusBarOption('statusBarRemaining', true)">{{ uiText.statusRemainingOn }}</q-btn>
                                    <q-btn flat dense no-caps :class="{'is-active': !activePreferences.statusBarRemaining}" @click="setStatusBarOption('statusBarRemaining', false)">{{ uiText.statusRemainingOff }}</q-btn>
                                </div>
                            </div>
                        </section>
                    </template>
                </div>
            </div>
        </div>

        <div v-if="loading" class="reader-loading">
            <q-icon name="la la-spinner" class="icon-rotate text-green-8" size="28px" />
            <div class="q-ml-sm">{{ loadingMessage || uiText.loadingBook }}</div>
        </div>

        <div v-else-if="error" class="reader-error">
            {{ error }}
        </div>

        <div v-else-if="!bookUid && !isStandaloneMode" class="reader-home">
            <div class="reader-home-panel">
                <div class="reader-home-head">
                    <div>
                        <div class="reader-home-kicker">{{ uiText.readerWebApp }}</div>
                        <h1 class="reader-home-title">{{ uiText.readerHomeTitle }}</h1>
                        <div class="reader-home-subtitle">{{ readerHomeSubtitle }}</div>
                    </div>
                    <div class="reader-home-actions">
                        <div class="reader-theme-switch reader-theme-switch--themes reader-home-theme">
                            <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'dark'}" @click="setTheme('dark')">{{ uiText.themeDark }}</q-btn>
                            <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'oled'}" @click="setTheme('oled')">{{ uiText.themeOled }}</q-btn>
                            <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'warm-dark'}" @click="setTheme('warm-dark')">{{ uiText.themeWarmDark }}</q-btn>
                            <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'sepia'}" @click="setTheme('sepia')">{{ uiText.themeSepia }}</q-btn>
                            <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'light'}" @click="setTheme('light')">{{ uiText.themeLight }}</q-btn>
                            <q-btn flat dense no-caps :class="{'is-active': effectiveReaderTheme === 'eink'}" @click="setTheme('eink')">{{ uiText.themeEink }}</q-btn>
                        </div>
                        <q-btn
                            v-if="readerHomeCanLogin"
                            flat
                            no-caps
                            icon="la la-sign-in-alt"
                            class="reader-home-action-btn reader-home-action-btn--primary"
                            @click="promptReaderProfileLogin"
                        >
                            {{ uiText.profileLoginAction }}
                        </q-btn>
                    </div>
                </div>

                <div v-if="readerHomeLoading" class="reader-home-state">
                    <q-icon name="la la-spinner" class="icon-rotate" size="22px" />
                    <span>{{ uiText.loadingBook }}</span>
                </div>

                <div v-if="!readerHomeLoading && !readerHomeCanLogin" class="reader-home-tools">
                    <div class="reader-home-tabs">
                        <div class="reader-home-tab-list">
                            <button
                                v-for="item in readerHomeFilterOptions"
                                :key="item.value"
                                type="button"
                                class="reader-home-tab"
                                :class="{'is-active': readerHomeFilter === item.value}"
                                :disabled="readerHomeResetting"
                                @click="setReaderHomeFilter(item.value)"
                            >
                                {{ item.label }} <span>{{ readerHomeCounters[item.value] || 0 }}</span>
                            </button>
                        </div>
                        <div class="reader-home-tab-actions">
                            <q-btn
                                flat
                                dense
                                no-caps
                                icon="la la-undo-alt"
                                class="reader-home-reset-btn reader-home-action-btn reader-home-action-btn--danger"
                                :disable="readerHomeResetting || !(readerHomeCounters.all > 0)"
                                :loading="readerHomeResetting"
                                @click="resetReaderHomeProgress"
                            >
                                {{ uiText.resetReaderProgress }}
                            </q-btn>
                            <q-btn
                                flat
                                dense
                                round
                                icon="la la-sync"
                                class="reader-home-refresh-btn reader-home-action-btn"
                                :aria-label="uiText.refresh"
                                :disable="readerHomeResetting"
                                @click="loadReaderHome"
                            >
                                <q-tooltip :delay="600">{{ uiText.refresh }}</q-tooltip>
                            </q-btn>
                        </div>
                    </div>

                    <div class="reader-home-search-row">
                        <q-input
                            v-model="readerHomeSearch"
                            :dark="isDarkReaderTheme"
                            dense
                            outlined
                            clearable
                            :disable="readerHomeResetting"
                            debounce="250"
                            class="reader-home-search"
                            :placeholder="uiText.readerHomeSearchPlaceholder"
                            @update:model-value="loadReaderHome"
                        >
                            <template v-slot:prepend>
                                <q-icon name="la la-search" />
                            </template>
                        </q-input>
                        <q-select
                            v-model="readerHomeSort"
                            :options="readerHomeSortOptions"
                            behavior="menu"
                            :dark="isDarkReaderTheme"
                            popup-content-class="reader-font-menu"
                            :popup-content-style="readerDialogStyle"
                            dense
                            outlined
                            emit-value
                            map-options
                            options-dense
                            :disable="readerHomeResetting"
                            class="reader-home-sort"
                            dropdown-icon="la la-angle-down"
                            @update:model-value="loadReaderHome"
                        />
                    </div>
                </div>

                <div v-if="!readerHomeLoading && !readerHomeCanLogin && readerHomeBooks.length" class="reader-home-list">
                    <div
                        v-for="book in readerHomeBooks"
                        :key="book.bookUid"
                        class="reader-home-book"
                    >
                        <div class="reader-home-book-main">
                            <div class="reader-home-book-title">{{ book.title || uiText.untitledBook }}</div>
                            <div v-if="book.author" class="reader-home-book-meta">{{ book.author }}</div>
                            <div v-if="book.series" class="reader-home-book-meta">
                                {{ uiText.series }}: {{ book.series }}<span v-if="book.serno"> #{{ book.serno }}</span>
                            </div>
                            <div v-if="book.unavailable" class="reader-home-book-meta">
                                {{ uiText.readerHomeUnavailableText }}
                            </div>
                            <div class="reader-home-progress">
                                <div class="reader-home-progress-bar">
                                    <div class="reader-home-progress-fill" :style="{width: `${formatReaderHomePercent(book.percent)}%`}"></div>
                                </div>
                                <span>{{ formatReaderHomePercent(book.percent) }}%</span>
                            </div>
                        </div>
                        <div class="reader-home-book-actions">
                            <q-btn
                                v-if="book.unavailable" outline no-caps icon="la la-search"
                                class="reader-home-action-btn reader-home-action-btn--primary"
                                @click="openReaderReplacement(book)"
                            >Найти книгу</q-btn>
                            <q-btn
                                v-if="!book.hidden && !book.unavailable"
                                flat
                                no-caps
                                icon="la la-book-open"
                                class="reader-home-action-btn reader-home-action-btn--primary"
                                @click="openReaderHomeBook(book)"
                            >
                                {{ book.state === 'read' ? uiText.openBook : uiText.continueReading }}
                            </q-btn>
                            <q-btn
                                v-if="book.hidden"
                                flat
                                no-caps
                                icon="la la-undo"
                                class="reader-home-action-btn reader-home-action-btn--primary"
                                @click="restoreReaderHomeBook(book)"
                            >
                                {{ uiText.restoreToReading }}
                            </q-btn>
                            <q-btn
                                v-if="!book.hidden"
                                flat
                                no-caps
                                icon="la la-times"
                                class="reader-home-action-btn reader-home-action-btn--muted"
                                @click="removeReaderHomeBook(book)"
                            >
                                {{ uiText.removeFromReading }}
                            </q-btn>
                        </div>
                    </div>
                </div>

                <div v-else-if="!readerHomeLoading && readerHomeCanLogin" class="reader-home-state reader-home-state--locked">
                    <q-icon name="la la-user-lock" size="28px" />
                    <div>
                        <div class="reader-home-empty-title">{{ uiText.profileLoginRequired }}</div>
                        <div class="reader-home-empty-text">{{ uiText.profileLoginReaderHint }}</div>
                    </div>
                    <q-btn
                        flat
                        no-caps
                        icon="la la-sign-in-alt"
                        class="reader-home-action-btn reader-home-action-btn--primary"
                        @click="promptReaderProfileLogin"
                    >
                        {{ uiText.profileLoginAction }}
                    </q-btn>
                </div>

                <div v-else-if="!readerHomeLoading" class="reader-home-state reader-home-state--empty">
                    <q-icon name="la la-book-reader" size="28px" />
                    <div>
                        <div class="reader-home-empty-title">{{ uiText.readerHomeEmptyTitle }}</div>
                        <div class="reader-home-empty-text">{{ readerHomeEmptyText }}</div>
                    </div>
                </div>
            </div>
        </div>

        <template v-else>
            <div
                ref="scroller"
                class="reader-scroll"
                :class="{
                    'reader-scroll--paged': activePreferences.readMode === 'paged',
                    'reader-scroll--restoring': !isPagedMode && bookPreparing && restorePending && hasSavedProgress,
                }"
                @scroll="onScroll"
                @wheel="handleReaderWheel"
                @click="handleReaderTap"
                @touchstart.passive="handleReaderTouchStart"
                @touchend="handleReaderTouchEnd"
                @touchcancel="handleReaderTouchCancel"
            >
                <div
                    ref="readerShell"
                    class="reader-shell"
                    :class="{
                        'reader-shell--paged': activePreferences.readMode === 'paged',
                    }"
                    :style="readerShellStyle"
                >
                    <div v-if="coverSrc && !isPagedMode" class="reader-cover-box">
                        <img :src="coverSrc" class="reader-cover" :alt="title" />
                    </div>

                    <div
                        ref="readerBody"
                        class="reader-body"
                        :class="{
                            'reader-body--paged': activePreferences.readMode === 'paged',
                        }"
                        :lang="readerLanguage || undefined"
                        :style="readerBodyStyle"
                    >
                        <template v-if="!isPagedMode">
                            <div v-if="seriesLine" class="reader-series">
                                {{ seriesLine }}
                            </div>
                            <h1 class="reader-heading">
                                {{ title }}
                            </h1>
                            <div v-if="authorLine" class="reader-subheading">
                                {{ authorLine }}
                            </div>

                            <div v-if="hasContents && !isCompactLayout" class="reader-contents-inline">
                                <div class="reader-contents-inline-head">
                                <div class="reader-contents-inline-title">
                                    {{ uiText.contents }}
                                </div>
                                    <button class="reader-contents-toggle" @click="toggleInlineContents">
                                        {{ inlineContentsVisible ? uiText.hide : uiText.show }}
                                    </button>
                                </div>
                                <div v-if="inlineContentsVisible" class="reader-contents-inline-list">
                                    <button
                                        v-for="item in inlineContents"
                                        :key="item.id"
                                        class="reader-contents-chip"
                                        @click="jumpToContent(item.id)"
                                    >
                                        {{ item.title }}
                                    </button>
                                </div>
                            </div>

                            <div class="reader-progress-bar">
                                <div class="reader-progress-bar-fill" :style="{width: `${displayProgressPercent}%`}"></div>
                            </div>

                            <div ref="readerHtml" class="reader-html" v-html="readerRenderedHtml"></div>
                        </template>

                        <template v-else>
                            <div class="reader-pages">
                                <div ref="pageStage" class="reader-page-stage" :class="{'reader-page-stage--waiting': isPagedLayoutWaiting}">
                                    <article
                                        v-if="showPagedPreparingSheet"
                                        class="reader-page-sheet reader-page-sheet--placeholder"
                                        :class="{'reader-page-sheet--dual': isDualPagedSpread}"
                                    >
                                        <div class="reader-page-placeholder">
                                            <q-icon name="la la-spinner" class="icon-rotate" size="26px" />
                                            <div class="reader-page-placeholder-title">{{ uiText.loadingPagedPage }}</div>
                                            <div class="reader-page-placeholder-text">{{ pagedPreparingText }}</div>
                                        </div>
                                    </article>
                                    <transition :name="pagedTransitionName">
                                        <article
                                            v-if="activePagedPage"
                                            :key="`page-${currentPageIndex}-${activePagedSpread.length}-${activePagedPage.sectionId || 'page'}`"
                                            class="reader-page-sheet reader-page-sheet--live"
                                    :class="[{'reader-page-sheet--dual': isDualPagedSpread}, isDualPagedSpread ? '' : pagePaddingPreviewClass]"
                                            :data-page-index="currentPageIndex"
                                            :aria-hidden="isPagedLayoutWaiting || undefined"
                                        >
                                            <template v-if="isDualPagedSpread">
                                                <div class="reader-page-spread" :style="{gap: `${dualPageGap}px`}">
                                                    <section
                                                        v-for="spreadPage in activePagedSpread"
                                                        :key="spreadPage.index"
                                                        class="reader-page-column-sheet"
                                                        :class="[{'reader-page-column-sheet--empty': spreadPage.empty}, pagePaddingPreviewClass]"
                                                        :data-page-index="spreadPage.index"
                                                        :data-section-id="spreadPage.sectionId || ''"
                                                    >
                                                        <div class="reader-html" v-html="spreadPage.html"></div>
                                                    </section>
                                                </div>
                                            </template>
                                            <div v-else class="reader-html" v-html="activePagedPageRenderedHtml"></div>
                                        </article>
                                    </transition>
                                    <article
                                        ref="pageMeasure"
                                        class="reader-page-sheet reader-page-sheet--measure"
                                        aria-hidden="true"
                                    >
                                        <div class="reader-html"></div>
                                    </article>
                                </div>
                            </div>
                        </template>
                    </div>
                </div>
            </div>

            <transition name="reader-reflow-fade">
                <div
                    v-if="showLayoutRefreshIndicator"
                    class="reader-reflow-indicator"
                    :class="{'reader-reflow-indicator--compact': isCompactChromeLayoutRefresh}"
                >
                    <div class="reader-reflow-card" :class="{'reader-reflow-card--compact': isCompactChromeLayoutRefresh}">
                        <q-icon name="la la-spinner" class="icon-rotate" size="22px" />
                        <span>{{ uiText.refreshingLayout }}</span>
                    </div>
                </div>
            </transition>

            <transition name="reader-reflow-fade" :css="isCompactLayout">
                <div v-if="bookPreparing && !pagesStreaming" class="reader-reflow-indicator reader-reflow-indicator--strong">
                    <div class="reader-reflow-card reader-reflow-card--loading">
                        <q-icon name="la la-spinner" class="icon-rotate" size="24px" />
                        <span>{{ loadingMessage || uiText.loadingBook }}</span>
                    </div>
                </div>
            </transition>

            <div v-if="readerDebugEnabled" class="reader-debug-panel">
                <div class="reader-debug-title">Reader Debug</div>
                <div>mode: {{ isCompactLayout ? 'mobile' : 'desktop' }} / {{ isPagedMode ? 'paged' : 'scroll' }}</div>
                <div>page: {{ currentPage }}/{{ totalPages }}</div>
                <div>measure available: {{ readerDebug.measureAvailableHeight }}px</div>
                <div>measure content: {{ readerDebug.measureContentHeight }}px</div>
                <div>measure overflow: {{ readerDebug.measureOverflowPx }}px</div>
                <div>sheet height: {{ readerDebug.liveSheetHeight }}px</div>
                <div>sheet bottom safe: {{ readerDebug.liveSafeBottom }}px</div>
                <div>text last bottom: {{ readerDebug.liveTextBottom }}px</div>
                <div>live overflow: {{ readerDebug.liveOverflowPx }}px</div>
                <div>clip base: {{ readerDebug.baseBottomClipCompensation }}px</div>
                <div>clip dynamic: {{ currentDynamicBottomClipCompensation }}px</div>
                <div>clip total: {{ readerDebug.totalBottomClipCompensation }}px</div>
                <div>safety inset: {{ readerDebug.pagedContentSafetyInset }}px</div>
                <div>font/line: {{ activePreferences.fontSize }} / {{ activePreferences.lineHeight }}</div>
                <template v-if="readerDebug.paginationStats">
                    <div>pagination: {{ readerDebug.paginationStats.status }} / {{ readerDebug.paginationStats.durationMs }}ms</div>
                    <div>units: {{ readerDebug.paginationStats.fastUnits }} fast / {{ readerDebug.paginationStats.domUnits }} dom / {{ readerDebug.paginationStats.totalUnits }} total</div>
                    <div>splits: {{ readerDebug.paginationStats.fastSplits }} fast / {{ readerDebug.paginationStats.domSplits }} dom</div>
                    <div v-if="readerDebug.paginationStats.fallbackRoots && readerDebug.paginationStats.fallbackRoots.length">fallback: {{ readerDebug.paginationStats.fallbackRoots.join(', ') }}</div>
                </template>
                <div class="reader-debug-actions">
                    <button class="reader-debug-btn" @click.stop="adjustDebugBottomCompensation(-1)">- line</button>
                    <button class="reader-debug-btn" @click.stop="adjustDebugBottomCompensation(1)">+ line</button>
                    <button class="reader-debug-btn" @click.stop="resetDebugBottomCompensation">reset</button>
                </div>
            </div>
        </template>

        <div
            v-if="(bookUid || isStandaloneMode) && isCompactLayout && (showCompactStatusBar || !compactChromeHidden || controlsOpen)"
            ref="readerMobileFooter"
            class="reader-mobile-footer"
            :style="readerMobileFooterStyle"
            :class="{
                'reader-mobile-footer--settings': controlsOpen,
            }"
        >
            <div
                v-if="showCompactStatusBar && !controlsOpen"
                class="reader-status-bar"
                :class="statusBarClass"
                :style="statusBarStyle"
            >
                <q-icon
                    v-if="showCompactPagedBuildIndicator"
                    name="la la-spinner"
                    class="icon-rotate reader-status-bar-spinner"
                    size="14px"
                />
                <span class="reader-status-main">
                    {{ showCompactPagedBuildIndicator ? compactStatusBarBuildText : compactStatusBarText }}
                </span>
                <span v-if="activePreferences.statusBarClock" class="reader-status-clock">{{ statusClockText }}</span>
                <div v-if="activePreferences.statusBarProgressBar" class="reader-status-progress">
                    <div :style="{width: `${statusBarProgressPercent}%`}"></div>
                </div>
            </div>

            <div
                v-if="!compactChromeHidden && !controlsOpen"
                class="reader-mobile-bar"
                :class="{
                    'reader-mobile-bar--with-contents': hasContentsMenu,
                    'reader-mobile-bar--tts': canUseReaderAudio,
                }"
            >
                <q-btn
                    flat
                    no-caps
                    stack
                    icon="la la-bookmark"
                    :label="uiText.myPlaces"
                    class="reader-mobile-btn"
                    @click="openPlacesDialog(defaultPlacesTab)"
                />
                <q-btn
                    v-if="hasContentsMenu"
                    flat
                    no-caps
                    stack
                    icon="la la-list"
                    :label="uiText.contents"
                    class="reader-mobile-btn"
                    @click="toggleContentsDialog"
                />
                <q-btn
                    v-if="canUseReaderAudio"
                    flat no-caps stack icon="la la-headphones" label="Озвучка"
                    class="reader-mobile-btn" aria-label="Озвучка книги"
                    :disable="loading || !readerHtml"
                    @click="openReaderAudio"
                />
                <q-btn
                    flat
                    no-caps
                    stack
                    icon="la la-sliders-h"
                    :label="uiText.settings"
                    class="reader-mobile-btn"
                    :class="{'is-active': controlsOpen}"
                    @click="toggleControls"
                />
                <q-btn
                    flat
                    no-caps
                    stack
                    :icon="fullscreenActive ? 'la la-compress-arrows-alt' : 'la la-expand-arrows-alt'"
                    :label="uiText.screen"
                    class="reader-mobile-btn"
                    @click="toggleFullscreen"
                />
            </div>
        </div>

        <div
            v-if="bookUid && showCompactPagedBuildOverlay"
            class="reader-compact-build-overlay"
            :class="{'reader-compact-build-overlay--above-chrome': !compactChromeHidden}"
        >
            <div class="reader-status-bar" :class="statusBarClass" :style="statusBarStyle">
                <q-icon name="la la-spinner" class="icon-rotate reader-status-bar-spinner" size="14px" />
                <span class="reader-status-main">{{ compactStatusBarBuildText }}</span>
            </div>
        </div>

        <div
            v-if="bookUid && showDesktopStatusBar"
            class="reader-desktop-footer"
            :class="{'reader-desktop-footer--edge': activePreferences.statusBarAlign === 'edge'}"
        >
            <div class="reader-status-bar reader-status-bar--desktop" :class="statusBarClass" :style="statusBarStyle">
                <q-icon v-if="showDesktopPagedBuildIndicator" name="la la-spinner" class="icon-rotate reader-status-bar-spinner" size="14px" />
                <span class="reader-status-main">{{ showDesktopPagedBuildIndicator ? compactStatusBarBuildText : desktopStatusBarText }}</span>
                <span v-if="activePreferences.statusBarClock" class="reader-status-clock">{{ statusClockText }}</span>
                <div v-if="activePreferences.statusBarProgressBar" class="reader-status-progress">
                    <div :style="{width: `${statusBarProgressPercent}%`}"></div>
                </div>
            </div>
        </div>

        <div v-if="fullscreenActive && contentsDialogOpen" class="reader-overlay-panel std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
            <div class="reader-dialog-header">
                <div class="reader-dialog-heading">
                    <q-btn
                        v-if="contentsPanelView === 'annotation'"
                        flat
                        dense
                        round
                        icon="la la-arrow-left"
                        :aria-label="uiText.backToContents"
                        @click="showContentsList"
                    />
                    <div class="reader-dialog-title">
                        {{ contentsPanelView === 'annotation' ? uiText.annotation : uiText.contents }}
                    </div>
                </div>
                <q-btn flat dense round icon="la la-times" @click="closeContentsDialog" />
            </div>

            <div class="reader-dialog-body" :class="{'reader-dialog-body--annotation': contentsPanelView === 'annotation'}">
                <div
                    v-if="contentsPanelView === 'annotation'"
                    class="reader-html reader-annotation-html"
                    :style="readerAnnotationStyle"
                    @click="handleReaderAnnotationClick"
                    v-html="readerAnnotationHtml"
                ></div>
                <template v-else>
                    <button
                        v-if="hasAnnotation"
                        type="button"
                        class="reader-dialog-link reader-dialog-link--feature"
                        @click="showReaderAnnotation"
                    >
                        <q-icon name="la la-info-circle" />
                        <span>{{ uiText.annotation }}</span>
                        <q-icon name="la la-angle-right" />
                    </button>
                    <button
                        v-if="hasBookNotes"
                        type="button"
                        class="reader-dialog-link reader-dialog-link--feature"
                        data-testid="reader-notes-link"
                        @click="showReaderNotes"
                    >
                        <q-icon name="la la-sticky-note" />
                        <span>{{ uiText.bookNotes }}</span>
                        <q-icon name="la la-angle-right" />
                    </button>
                    <div v-if="(hasAnnotation || hasBookNotes) && displayContents.length" class="reader-dialog-separator" role="separator"></div>
                    <button
                        v-for="item in displayContents"
                        :key="item.id"
                        class="reader-dialog-link"
                        :class="{'is-active': item.id === currentSectionId}"
                        @click="jumpToContent(item.id)"
                    >
                        {{ item.title }}
                    </button>
                </template>
            </div>
        </div>

        <div v-if="fullscreenActive && bookmarksDialogOpen" class="reader-overlay-panel std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
            <div class="reader-dialog-header">
                <div class="reader-dialog-title">{{ uiText.myPlaces }}</div>
                <div class="reader-dialog-header-actions">
                    <q-btn
                        v-if="bookmarks.length"
                        flat
                        dense
                        no-caps
                        size="sm"
                        icon="la la-file-download"
                        label=".md"
                        title="Экспорт заметок и цитат в Markdown"
                        @click="exportBookmarksToMarkdown"
                    />
                    <q-btn
                        v-if="bookmarks.length"
                        flat
                        dense
                        round
                        size="sm"
                        icon="la la-copy"
                        title="Скопировать в Markdown"
                        @click="copyBookmarksToMarkdown"
                    />
                    <q-btn flat dense round icon="la la-times" @click="bookmarksDialogOpen = false" />
                </div>
            </div>

            <div class="reader-dialog-body">
                <div class="reader-dialog-tabs">
                    <button
                        type="button"
                        class="reader-dialog-tab"
                        :class="{'is-active': currentPlacesTab === 'progress'}"
                        @click="currentPlacesTab = 'progress'"
                    >
                        {{ uiText.continueReading }}
                    </button>
                    <button
                        type="button"
                        class="reader-dialog-tab"
                        :class="{'is-active': currentPlacesTab === 'bookmarks'}"
                        @click="currentPlacesTab = 'bookmarks'"
                    >
                        {{ uiText.bookmarks }} <span v-if="plainBookmarks.length">{{ plainBookmarks.length }}</span>
                    </button>
                    <button
                        type="button"
                        class="reader-dialog-tab"
                        :class="{'is-active': currentPlacesTab === 'notes'}"
                        @click="currentPlacesTab = 'notes'"
                    >
                        {{ uiText.notes }} <span v-if="noteBookmarks.length">{{ noteBookmarks.length }}</span>
                    </button>
                </div>

                <quote-export :book="bookmarkBook" :bookmarks="bookmarks" :contents="contents" />
                <div v-if="currentPlacesTab !== 'progress' && hasColoredBookmarks" class="reader-color-filter">
                    <button
                        type="button"
                        class="reader-color-filter__chip"
                        :class="{'is-active': !bookmarkColorFilter}"
                        @click="bookmarkColorFilter = ''"
                    >
                        Все
                    </button>
                    <button
                        v-for="color in highlightColorOptions"
                        :key="color.id"
                        type="button"
                        class="reader-color-filter__dot"
                        :class="{'is-active': bookmarkColorFilter === color.id}"
                        :style="{backgroundColor: color.swatch}"
                        :title="color.label"
                        :aria-label="color.label"
                        @click="bookmarkColorFilter = bookmarkColorFilter === color.id ? '' : color.id"
                    />
                </div>

                <div v-if="currentPlacesTab === 'progress'" class="reader-continue-card">
                    <div class="reader-continue-title">{{ currentSectionTitle || title }}</div>
                    <div class="reader-continue-meta">
                        {{ displayProgressPercent }}%<span v-if="showDisplayPagedPageCounter"> | {{ displayCurrentPage }}/{{ displayTotalPages }}</span>
                    </div>
                    <div v-if="progress.updatedAt" class="reader-continue-updated">{{ formatBookmarkDate(progress.updatedAt) }}</div>
                    <div class="reader-continue-actions">
                        <q-btn flat dense no-caps icon="la la-book-open" class="reader-inline-action-btn" @click="jumpToProgress">{{ uiText.continueReading }}</q-btn>
                        <q-btn flat dense no-caps icon="la la-bookmark" class="reader-inline-action-btn" @click="addCurrentBookmark">{{ uiText.bookmark }}</q-btn>
                    </div>
                </div>

                <template v-else-if="currentPlacesTab === 'bookmarks'">
                    <button
                        v-for="item in filteredPlainBookmarks"
                        :key="item.id"
                        class="reader-dialog-link reader-dialog-link--bookmark"
                        @click="jumpToBookmark(item)"
                    >
                        <span
                            v-if="item.color"
                            class="reader-bookmark-color-dot"
                            :style="{backgroundColor: highlightSwatch(item.color)}"
                        />
                        <span class="reader-dialog-link-text">
                            <span>{{ item.title }}</span>
                            <small v-if="item.excerpt" class="reader-dialog-link-subtext">{{ item.excerpt }}</small>
                        </span>
                        <span class="reader-dialog-link-meta">{{ Math.round((Number(item.percent || 0) || 0) * 100) }}%</span>
                        <q-btn
                            flat
                            dense
                            round
                            icon="la la-pen"
                            class="reader-bookmark-edit"
                            title="Редактировать"
                            @click.stop="editBookmark(item)"
                        />
                        <q-btn
                            flat
                            dense
                            round
                            icon="la la-trash"
                            class="reader-bookmark-delete"
                            @click.stop="removeBookmark(item.id)"
                        />
                    </button>
                    <div v-if="!filteredPlainBookmarks.length" class="reader-dialog-empty">{{ uiText.noBookmarks }}</div>
                </template>

                <template v-else>
                    <button
                        v-for="item in filteredNoteBookmarks"
                        :key="item.id"
                        class="reader-dialog-link reader-dialog-link--bookmark"
                        @click="jumpToBookmark(item)"
                    >
                        <span
                            v-if="item.color"
                            class="reader-bookmark-color-dot"
                            :style="{backgroundColor: highlightSwatch(item.color)}"
                        />
                        <span class="reader-dialog-link-text">
                            <span>{{ item.title }}</span>
                            <small v-if="item.note" class="reader-dialog-link-note">{{ item.note }}</small>
                            <small v-if="item.excerpt" class="reader-dialog-link-subtext">{{ item.excerpt }}</small>
                        </span>
                        <span class="reader-dialog-link-meta">{{ Math.round((Number(item.percent || 0) || 0) * 100) }}%</span>
                        <q-btn
                            flat
                            dense
                            round
                            icon="la la-pen"
                            class="reader-bookmark-edit"
                            title="Редактировать"
                            @click.stop="editBookmark(item)"
                        />
                        <q-btn
                            flat
                            dense
                            round
                            icon="la la-trash"
                            class="reader-bookmark-delete"
                            @click.stop="removeBookmark(item.id)"
                        />
                    </button>
                    <div v-if="!filteredNoteBookmarks.length" class="reader-dialog-empty">{{ uiText.noNotes }}</div>
                </template>
            </div>
        </div>

        <div v-if="fullscreenActive && helpDialogOpen" class="reader-overlay-panel std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
            <div class="reader-dialog-header">
                <div class="reader-dialog-title">{{ uiText.readerHelp }}</div>
                <q-btn flat dense round icon="la la-times" @click="helpDialogOpen = false" />
            </div>

            <div class="reader-dialog-body">
                <div class="reader-help-intro">{{ readerHelpIntro }}</div>
                <ReaderShortcuts :key="currentUserId" :user="currentUserId" />
                <div v-for="item in readerHelpItems" :key="item" class="reader-help-item">{{ item }}</div>
            </div>
        </div>

        <div v-if="fullscreenActive && searchDialogOpen && isPagedMode" class="reader-overlay-panel std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
            <div class="reader-dialog-header">
                <div class="reader-dialog-title">{{ uiText.searchTitle }}</div>
                <q-btn flat dense round icon="la la-times" @click="searchDialogOpen = false" />
            </div>

            <div class="reader-dialog-body">
                <q-input
                    v-model="searchQuery"
                    dense
                    outlined
                    clearable
                    :aria-label="uiText.searchTitle"
                    :placeholder="uiText.searchPlaceholder"
                    @update:model-value="handleSearchInput"
                    @keyup.enter="handleSearchEnter"
                />
                <div class="reader-search-toolbar">
                    <q-btn
                        flat
                        dense
                        no-caps
                        icon="la la-angle-left"
                        :label="uiText.searchPrev"
                        class="reader-inline-action-btn"
                        :disable="!hasSearchResults"
                        @click="jumpToPrevSearchResult"
                    />
                    <q-btn
                        flat
                        dense
                        no-caps
                        icon-right="la la-angle-right"
                        :label="uiText.searchNext"
                        class="reader-inline-action-btn"
                        :disable="!hasSearchResults"
                        @click="jumpToNextSearchResult"
                    />
                </div>
                <div class="reader-search-meta">
                    <span v-if="hasSearchResults">{{ searchResultsLabel }}</span>
                    <span v-else-if="String(searchQuery || '').trim() && !searchInputTimer">{{ uiText.searchEmpty }}</span>
                    <span v-else>{{ uiText.searchHint }}</span>
                </div>
            </div>
        </div>

        <q-dialog v-if="!fullscreenActive" v-model="contentsDialogOpen" position="right">
            <div class="reader-dialog reader-dialog--contents std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
                <div class="reader-dialog-header">
                    <div class="reader-dialog-heading">
                        <q-btn
                            v-if="contentsPanelView === 'annotation'"
                            flat
                            dense
                            round
                            icon="la la-arrow-left"
                            :aria-label="uiText.backToContents"
                            @click="showContentsList"
                        />
                        <div class="reader-dialog-title">
                            {{ contentsPanelView === 'annotation' ? uiText.annotation : uiText.contents }}
                        </div>
                    </div>
                    <q-btn flat dense round icon="la la-times" @click="closeContentsDialog" />
                </div>

                <div class="reader-dialog-body" :class="{'reader-dialog-body--annotation': contentsPanelView === 'annotation'}">
                    <div
                        v-if="contentsPanelView === 'annotation'"
                        :ref="setDialogAnnotation"
                        class="reader-html reader-annotation-html"
                        :style="readerAnnotationStyle"
                        @click="handleReaderAnnotationClick"
                        v-html="readerAnnotationHtml"
                    ></div>
                    <template v-else>
                        <button
                            v-if="hasAnnotation"
                            type="button"
                            class="reader-dialog-link reader-dialog-link--feature"
                            @click="showReaderAnnotation"
                        >
                            <q-icon name="la la-info-circle" />
                            <span>{{ uiText.annotation }}</span>
                            <q-icon name="la la-angle-right" />
                        </button>
                        <button
                            v-if="hasBookNotes"
                            type="button"
                            class="reader-dialog-link reader-dialog-link--feature"
                            data-testid="reader-notes-link"
                            @click="showReaderNotes"
                        >
                            <q-icon name="la la-sticky-note" />
                            <span>{{ uiText.bookNotes }}</span>
                            <q-icon name="la la-angle-right" />
                        </button>
                        <div v-if="(hasAnnotation || hasBookNotes) && displayContents.length" class="reader-dialog-separator" role="separator"></div>
                        <button
                            v-for="item in displayContents"
                            :key="item.id"
                            class="reader-dialog-link"
                            :class="{'is-active': item.id === currentSectionId}"
                            @click="jumpToContent(item.id)"
                        >
                            {{ item.title }}
                        </button>
                    </template>
                </div>
            </div>
        </q-dialog>

        <q-dialog v-if="!fullscreenActive" v-model="bookmarksDialogOpen" position="right">
            <div class="reader-dialog reader-dialog--contents std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
                <div class="reader-dialog-header">
                    <div class="reader-dialog-title">{{ uiText.myPlaces }}</div>
                    <div class="reader-dialog-header-actions">
                        <q-btn
                            v-if="bookmarks.length"
                            flat
                            dense
                            no-caps
                            size="sm"
                            icon="la la-file-download"
                            label=".md"
                            title="Экспорт заметок и цитат в Markdown"
                            @click="exportBookmarksToMarkdown"
                        />
                        <q-btn
                            v-if="bookmarks.length"
                            flat
                            dense
                            round
                            size="sm"
                            icon="la la-copy"
                            title="Скопировать в Markdown"
                            @click="copyBookmarksToMarkdown"
                        />
                        <q-btn flat dense round icon="la la-times" @click="bookmarksDialogOpen = false" />
                    </div>
                </div>

                <div class="reader-dialog-body">
                    <div class="reader-dialog-tabs">
                        <button
                            type="button"
                            class="reader-dialog-tab"
                            :class="{'is-active': currentPlacesTab === 'progress'}"
                            @click="currentPlacesTab = 'progress'"
                        >
                            {{ uiText.continueReading }}
                        </button>
                        <button
                            type="button"
                            class="reader-dialog-tab"
                            :class="{'is-active': currentPlacesTab === 'bookmarks'}"
                            @click="currentPlacesTab = 'bookmarks'"
                        >
                            {{ uiText.bookmarks }} <span v-if="plainBookmarks.length">{{ plainBookmarks.length }}</span>
                        </button>
                        <button
                            type="button"
                            class="reader-dialog-tab"
                            :class="{'is-active': currentPlacesTab === 'notes'}"
                            @click="currentPlacesTab = 'notes'"
                        >
                            {{ uiText.notes }} <span v-if="noteBookmarks.length">{{ noteBookmarks.length }}</span>
                        </button>
                    </div>

                    <quote-export :book="bookmarkBook" :bookmarks="bookmarks" :contents="contents" />
                    <div v-if="currentPlacesTab !== 'progress' && hasColoredBookmarks" class="reader-color-filter">
                        <button
                            type="button"
                            class="reader-color-filter__chip"
                            :class="{'is-active': !bookmarkColorFilter}"
                            @click="bookmarkColorFilter = ''"
                        >
                            Все
                        </button>
                        <button
                            v-for="color in highlightColorOptions"
                            :key="color.id"
                            type="button"
                            class="reader-color-filter__dot"
                            :class="{'is-active': bookmarkColorFilter === color.id}"
                            :style="{backgroundColor: color.swatch}"
                            :title="color.label"
                            :aria-label="color.label"
                            @click="bookmarkColorFilter = bookmarkColorFilter === color.id ? '' : color.id"
                        />
                    </div>

                    <div v-if="currentPlacesTab === 'progress'" class="reader-continue-card">
                        <div class="reader-continue-title">{{ currentSectionTitle || title }}</div>
                        <div class="reader-continue-meta">
                            {{ displayProgressPercent }}%<span v-if="showDisplayPagedPageCounter"> | {{ displayCurrentPage }}/{{ displayTotalPages }}</span>
                        </div>
                        <div v-if="progress.updatedAt" class="reader-continue-updated">{{ formatBookmarkDate(progress.updatedAt) }}</div>
                        <div class="reader-continue-actions">
                            <q-btn flat dense no-caps icon="la la-book-open" class="reader-inline-action-btn" @click="jumpToProgress">{{ uiText.continueReading }}</q-btn>
                            <q-btn flat dense no-caps icon="la la-bookmark" class="reader-inline-action-btn" @click="addCurrentBookmark">{{ uiText.bookmark }}</q-btn>
                        </div>
                    </div>

                    <template v-else-if="currentPlacesTab === 'bookmarks'">
                        <button
                            v-for="item in filteredPlainBookmarks"
                            :key="item.id"
                            class="reader-dialog-link reader-dialog-link--bookmark"
                            @click="jumpToBookmark(item)"
                        >
                            <span
                                v-if="item.color"
                                class="reader-bookmark-color-dot"
                                :style="{backgroundColor: highlightSwatch(item.color)}"
                            />
                            <span class="reader-dialog-link-text">
                                <span>{{ item.title }}</span>
                                <small v-if="item.excerpt" class="reader-dialog-link-subtext">{{ item.excerpt }}</small>
                            </span>
                            <span class="reader-dialog-link-meta">{{ Math.round((Number(item.percent || 0) || 0) * 100) }}%</span>
                            <q-btn
                                flat
                                dense
                                round
                                icon="la la-pen"
                                class="reader-bookmark-edit"
                                title="Редактировать"
                                @click.stop="editBookmark(item)"
                            />
                            <q-btn
                                flat
                                dense
                                round
                                icon="la la-trash"
                                class="reader-bookmark-delete"
                                @click.stop="removeBookmark(item.id)"
                            />
                        </button>
                        <div v-if="!filteredPlainBookmarks.length" class="reader-dialog-empty">{{ uiText.noBookmarks }}</div>
                    </template>

                    <template v-else>
                        <button
                            v-for="item in filteredNoteBookmarks"
                            :key="item.id"
                            class="reader-dialog-link reader-dialog-link--bookmark"
                            @click="jumpToBookmark(item)"
                        >
                            <span
                                v-if="item.color"
                                class="reader-bookmark-color-dot"
                                :style="{backgroundColor: highlightSwatch(item.color)}"
                            />
                            <span class="reader-dialog-link-text">
                                <span>{{ item.title }}</span>
                                <small v-if="item.note" class="reader-dialog-link-note">{{ item.note }}</small>
                                <small v-if="item.excerpt" class="reader-dialog-link-subtext">{{ item.excerpt }}</small>
                            </span>
                            <span class="reader-dialog-link-meta">{{ Math.round((Number(item.percent || 0) || 0) * 100) }}%</span>
                            <q-btn
                                flat
                                dense
                                round
                                icon="la la-pen"
                                class="reader-bookmark-edit"
                                title="Редактировать"
                                @click.stop="editBookmark(item)"
                            />
                            <q-btn
                                flat
                                dense
                                round
                                icon="la la-trash"
                                class="reader-bookmark-delete"
                                @click.stop="removeBookmark(item.id)"
                            />
                        </button>
                        <div v-if="!filteredNoteBookmarks.length" class="reader-dialog-empty">{{ uiText.noNotes }}</div>
                    </template>
                </div>
            </div>
        </q-dialog>

        <q-dialog v-if="!fullscreenActive" v-model="helpDialogOpen" position="right">
            <div class="reader-dialog reader-dialog--contents std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
                <div class="reader-dialog-header">
                    <div class="reader-dialog-title">{{ uiText.readerHelp }}</div>
                    <q-btn flat dense round icon="la la-times" @click="helpDialogOpen = false" />
                </div>

                <div class="reader-dialog-body">
                    <div class="reader-help-intro">{{ readerHelpIntro }}</div>
                    <ReaderShortcuts :key="currentUserId" :user="currentUserId" />
                    <div v-for="item in readerHelpItems" :key="item" class="reader-help-item">{{ item }}</div>
                </div>
            </div>
        </q-dialog>

        <q-dialog v-if="!fullscreenActive && isPagedMode" v-model="searchDialogOpen" position="right">
            <div class="reader-dialog reader-dialog--contents std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
                <div class="reader-dialog-header">
                    <div class="reader-dialog-title">{{ uiText.searchTitle }}</div>
                    <q-btn flat dense round icon="la la-times" @click="searchDialogOpen = false" />
                </div>

                <div class="reader-dialog-body">
                    <q-input
                        v-model="searchQuery"
                        dense
                        outlined
                        clearable
                        :aria-label="uiText.searchTitle"
                        :placeholder="uiText.searchPlaceholder"
                        @update:model-value="handleSearchInput"
                        @keyup.enter="handleSearchEnter"
                    />
                    <div class="reader-search-toolbar">
                        <q-btn
                            flat
                            dense
                            no-caps
                            icon="la la-angle-left"
                            :label="uiText.searchPrev"
                            class="reader-inline-action-btn"
                            :disable="!hasSearchResults"
                            @click="jumpToPrevSearchResult"
                        />
                        <q-btn
                            flat
                            dense
                            no-caps
                            icon-right="la la-angle-right"
                            :label="uiText.searchNext"
                            class="reader-inline-action-btn"
                            :disable="!hasSearchResults"
                            @click="jumpToNextSearchResult"
                        />
                    </div>
                    <div class="reader-search-meta">
                        <span v-if="hasSearchResults">{{ searchResultsLabel }}</span>
                        <span v-else-if="String(searchQuery || '').trim() && !searchInputTimer">{{ uiText.searchEmpty }}</span>
                        <span v-else>{{ uiText.searchHint }}</span>
                    </div>
                </div>
            </div>
        </q-dialog>


        <q-dialog v-model="readerReplacementOpen" :persistent="readerReplacementSaving">
            <div class="reader-dialog reader-dialog--composer std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
                <div class="reader-dialog-header">
                    <div class="reader-dialog-title">Найти книгу</div>
                    <q-btn flat dense round icon="la la-times" aria-label="Закрыть" :disable="readerReplacementSaving" @click="readerReplacementOpen = false" />
                </div>
                <div class="reader-dialog-body reader-replacement-body">
                    <div>Сохранено {{ formatReaderHomePercent(readerReplacementSource && readerReplacementSource.percent) }}% чтения. Выберите эту же книгу в текущей библиотеке.</div>
                    <div v-if="readerReplacementSource && readerReplacementSource.textSnippet" class="reader-compose-excerpt">{{ readerReplacementSource.textSnippet }}</div>
                    <form class="reader-replacement-search" @submit.prevent="searchReaderReplacement">
                        <q-input v-model="readerReplacementTitle" outlined label="Название" :disable="readerReplacementBusy || readerReplacementSaving" />
                        <q-input v-model="readerReplacementAuthor" outlined label="Автор" :disable="readerReplacementBusy || readerReplacementSaving" />
                        <q-btn outline no-caps type="submit" icon="la la-search" label="Найти" :loading="readerReplacementBusy" :disable="readerReplacementSaving || (!readerReplacementTitle.trim() && !readerReplacementAuthor.trim())" />
                    </form>
                    <div v-if="readerReplacementError" role="alert" class="reader-replacement-error">{{ readerReplacementError }}</div>
                    <div v-if="readerReplacementSearched && !readerReplacementBusy">Найдено: {{ readerReplacementTotal }}<span v-if="readerReplacementTotal > 20">. Первые 20 книг; уточните поиск.</span></div>
                    <button
                        v-for="candidate in readerReplacementBooks" :key="candidate._uid" type="button"
                        class="reader-dialog-link reader-replacement-result"
                        :class="{'reader-replacement-result--selected': readerReplacementSelected === candidate._uid}"
                        :aria-pressed="readerReplacementSelected === candidate._uid" :disabled="readerReplacementSaving"
                        @click="readerReplacementSelected = candidate._uid; readerReplacementError = ''"
                    >
                        <strong>{{ candidate.title }}</strong>
                        <span>{{ candidate.author }}<template v-if="candidate.ext"> · {{ String(candidate.ext).toUpperCase() }}</template></span>
                        <span v-if="candidate.series">{{ candidate.series }}<span v-if="candidate.serno"> #{{ candidate.serno }}</span></span>
                    </button>
                    <div v-if="readerReplacementSelected" class="reader-replacement-hint">Перенесём позицию, закладки, полки, аудио и цели чтения. В другом издании место чтения может немного отличаться.</div>
                    <q-btn v-if="readerReplacementSelected" outline no-caps icon="la la-exchange-alt" label="Перенести прогресс" :loading="readerReplacementSaving" :disable="readerReplacementBusy" @click="saveReaderReplacement" />
                </div>
            </div>
        </q-dialog>

        <q-dialog v-model="bookmarkComposerOpen">
            <div class="reader-dialog reader-dialog--composer std-dialog-card--reader" :class="readerThemeClass" :style="readerDialogSurfaceStyle">
                <div class="reader-dialog-header">
                    <div class="reader-dialog-title">{{ bookmarkDraft.id ? 'Редактировать заметку' : uiText.newPlace }}</div>
                    <q-btn flat dense round icon="la la-times" @click="bookmarkComposerOpen = false" />
                </div>

                <div class="reader-dialog-body">
                    <div class="reader-compose-title">{{ bookmarkDraft.title || title }}</div>
                    <div v-if="bookmarkDraft.excerpt" class="reader-compose-excerpt">{{ bookmarkDraft.excerpt }}</div>
                    <div v-if="bookmarkDraft.excerpt" class="reader-compose-colors">
                        <span class="reader-compose-colors__label">Цвет цитаты</span>
                        <div class="reader-compose-colors__row">
                            <button
                                type="button"
                                class="reader-color-filter__chip"
                                :class="{'is-active': !bookmarkDraft.color}"
                                @click="bookmarkDraft.color = ''"
                            >
                                Нет
                            </button>
                            <button
                                v-for="color in highlightColorOptions"
                                :key="color.id"
                                type="button"
                                class="reader-color-filter__dot"
                                :class="{'is-active': bookmarkDraft.color === color.id}"
                                :style="{backgroundColor: color.swatch}"
                                :title="color.label"
                                :aria-label="color.label"
                                @click="bookmarkDraft.color = color.id"
                            />
                        </div>
                    </div>
                    <q-input
                        class="reader-compose-input"
                        v-model="bookmarkDraft.note"
                        outlined
                        autogrow
                        type="textarea"
                        :label="uiText.noteLabel"
                    />
                    <div v-if="bookmarkDraft.id" class="reader-compose-actions">
                        <q-btn flat dense no-caps icon="la la-trash" color="negative" class="reader-inline-action-btn" @click="removeEditingBookmark">Удалить</q-btn>
                        <q-btn flat dense no-caps icon="la la-check" class="reader-inline-action-btn" @click="saveEditedBookmark">Сохранить</q-btn>
                    </div>
                    <div v-else class="reader-compose-actions">
                        <q-btn flat dense no-caps icon="la la-bookmark" class="reader-inline-action-btn" @click="saveBookmarkDraft('bookmark')">{{ uiText.simpleBookmark }}</q-btn>
                        <q-btn flat dense no-caps icon="la la-sticky-note" class="reader-inline-action-btn" @click="saveBookmarkDraft('note')">{{ uiText.saveAsNote }}</q-btn>
                    </div>
                </div>
            </div>
        </q-dialog>

        <ReaderSelectionToolbar
            :visible="selectionToolbar.visible"
            :x="selectionToolbar.x"
            :y="selectionToolbar.y"
            @highlight="highlightCurrentSelection"
            @note="openNoteForSelection"
            @copy="copyCurrentSelection"
            @bookmark="bookmarkCurrentSelection"
            @lookup="openSelectionLookup"
        />
        <SelectionLookup v-if="selectionLookup" :lookup="selectionLookup" @close="selectionLookup = null" @jump="jumpToMention" />

        <ReaderFootnotePopup
            ref="footnote"
            :visible="footnotePopup.visible"
            :html="footnotePopup.html"
            :target-id="footnotePopup.targetId"
            @close="closeFootnotePopup"
            @jump="jumpFromFootnotePopup"
        />
    </div>
</template>

<script>
import vueComponent from '../vueComponent.js';
import {defineAsyncComponent} from 'vue';
import Fb2Parser from '../../../server/core/fb2/Fb2Parser';
import readerContent from '../../../server/core/fb2/ReaderContent';
import ReaderLazyImages from './readerLazyImages';
import cloneDeep from 'lodash/cloneDeep';
import debounce from 'lodash/debounce';
import isEqual from 'lodash/isEqual';
const _ = {cloneDeep, debounce, isEqual};
import he from 'he';
import ReaderSelectionToolbar from './ReaderSelectionToolbar.vue';
import ReaderShortcuts from './ReaderShortcuts.vue';
import {shortcut} from './readerKeys';
import SelectionLookup from './SelectionLookup.vue';
import {earlierMentions} from './selectionLookup';
import ReaderFootnotePopup from './ReaderFootnotePopup.vue';
import QuoteExport from './QuoteExport.vue';
import {goalClock} from './readingGoalClock';
import readerPreferencesStorage from './readerPreferencesStorage';
import {clearStoredReaderProgress, readerProgressStorageKey} from './readerProgressStorage';
import * as pageCache from './readerPageCache';
import * as readerTextUtils from './readerTextUtils';
import {progressPercent as readingPercent} from '../../../shared/ReadingProgress';
import * as readerSearchUtils from './readerSearchUtils';
import * as readerPaginationUtils from './readerPaginationUtils';
import * as readerProgressUtils from './readerProgressUtils';
import {finishedInReader, queueNextVolume} from './readerContinuation';
import * as readerSpeechUtils from './readerSpeechUtils';
import {
    HIGHLIGHT_COLORS,
    applyHighlightsToHtml,
    collectHighlightTextMap,
    isReaderHighlight,
    computePagedHighlightBaseOffsets,
    extractHighlightPlainText,
    highlightColorMeta,
    measureSelectionInRoot,
    normalizeHighlightColor,
} from './readerHighlightsUtils';
import {
    copyBookmarksMarkdown,
    downloadBookmarksMarkdown,
} from './readerBookmarksExport';
import uiThemes from '../../../shared/UiThemes';

const readerPreferencesVersion = 3;
const readerDeviceProfileKeys = ['regularProfile', 'compactProfile'];
const readerDeviceScopedPreferenceKeys = new Set([
    'readMode',
    'pagedNavigation',
    'pagedDirection',
    'pageAnimation',
    'pageAnimationSpeed',
    'contentWidth',
    'contentWidthMode',
    'pagedSpreadMode',
    'dualPageGap',
    'pageVerticalPadding',
    'pageHorizontalPadding',
    'pagePaddingTop',
    'pagePaddingBottom',
    'pagePaddingLeft',
    'pagePaddingRight',
    'pageOuterGap',
    'pageOuterGapTop',
    'pageOuterGapBottom',
    'pageOuterGapLeft',
    'pageOuterGapRight',
]);

const componentOptions = {
    name: 'Reader',
    beforeRouteLeave() {
        return this.saveBeforeLeavingBook();
    },
    beforeRouteUpdate(to, from) {
        if (to.query.bookUid !== from.query.bookUid || to.params.bookUid !== from.params.bookUid)
            return this.saveBeforeLeavingBook();
    },
    components: {
        ScanReader: defineAsyncComponent(() => import('./scans/ScanReader.vue')),
        ReaderSelectionToolbar,
        SelectionLookup,
        ReaderShortcuts,
        ReaderFootnotePopup,
        QuoteExport,
    },
    watch: {
        readerSessionKey: {
            flush: 'sync',
            handler() {
                this.savePreferencesDebounced?.cancel();
                this.pendingThemeChoice = null;
                this.profileReaderPreferencesApplied = false;
                this.localReaderBackground = null;
                this.preferences = _.cloneDeep(this.defaultReaderPreferences);
                this.preferenceBaseline = this.preferences;
                if (!this.currentProfileReaderPreferences) this.applyStoredReaderPreferences();
            },
        },
        readerSourceKey: {
            immediate: true,
            handler(key) {
                if (key) this.loadReader();// no await
                else this.cancelReaderLoad();
            },
        },
        currentProfileReaderPreferences: {
            immediate: true,
            handler(newValue) {
                if (newValue && !this.profileReaderPreferencesApplied) {
                    this.profileReaderPreferencesApplied = true;
                    this.applyReaderPreferences(newValue, {persistLocal: true});
                }
            },
        },
        profileFollowAppTheme(value) {
            if (value === null || this.preferences.followAppTheme === value) return;
            const previous = this.bookUid && this.layoutSignatureForPreferences(this.activePreferences);
            this.preferences = {...this.preferences, followAppTheme: value};
            if (previous && !this.loading && previous !== this.layoutSignatureForPreferences(this.activePreferences))
                this.reflowReaderLayout();
        },
    },
};

class Reader {
    _options = componentOptions;
    _props = {
        standaloneSource: {
            type: Object,
            default: null,
        },
    };

    readerActive = true;
    scanDocument = null;
    loading = false;
    loadingMessage = '';
    bookPreparing = false;
    pagedBuildProgressPercent = 0;
    pagesStreaming = false;
    previewPageTurned = false;
    pendingStreamPage = null;
    error = '';
    title = '';
    authorLine = '';
    seriesLine = '';
    coverSrc = '';
    coverIntrinsicWidth = 0;
    coverIntrinsicHeight = 0;
    coverIntrinsicLoadId = 0;
    readerHtml = '';
    readerImageSources = [];
    readerImageProbeCancels = new Set();
    readerLanguage = 'ru';
    useBrowserSpeech = false;
    readerAnnotationHtml = '';
    readerNotesAnchorId = '';
    readerPageFootnotes = new Map();
    documentSearchText = null;
    pagedPages = [];
    currentPageIndex = 0;
    controlsOpen = false;
    contentsDialogOpen = false;
    contentsPanelView = 'contents';
    bookmarksDialogOpen = false;
    helpDialogOpen = false;
    searchDialogOpen = false;
    bookmarkComposerOpen = false;
    inlineContentsVisible = false;
    fullscreenActive = false;
    chromeHidden = false;
    readerMetaExpanded = false;
    resizeObserver = null;
    scrollerViewportWidth = 0;
    scrollerViewportHeight = 0;
    scrollerVisibleHeight = 0;
    contents = [];
    bookmarks = [];
    searchQuery = '';
    searchResults = [];
    currentSearchResultIndex = -1;
    searchInputTimer = null;
    readerHomeLoading = false;
    readerHomeResetting = false;
    readerHomeBooks = [];
    readerReplacementOpen = false;
    readerReplacementSource = null;
    readerReplacementProfile = '';
    readerReplacementTitle = '';
    readerReplacementAuthor = '';
    readerReplacementBooks = [];
    readerReplacementSelected = '';
    readerReplacementTotal = 0;
    readerReplacementSearched = false;
    readerReplacementBusy = false;
    readerReplacementSaving = false;
    readerReplacementError = '';
    readerHomeCounters = {all: 0, reading: 0, read: 0, hidden: 0};
    readerHomeFilter = 'reading';
    readerHomeSort = 'updatedDesc';
    readerHomeSearch = '';
    currentPlacesTab = 'progress';
    readerControlsTab = 'text';
    currentSectionId = '';
    readerNoteReturnPoint = null;
    pendingReaderAnchorJump = null;
    pendingReflowAnchor = null;
    stableReaderReflowAnchor = null;
    reflowPageStartOverride = null;
    reflowAnchorHighlightTimer = null;
    bookmarkDraft = {
        id: '',
        title: '',
        excerpt: '',
        note: '',
        color: '',
        percent: 0,
        sectionId: '',
        textOffset: -1,
        length: 0,
    };
    bookmarkColorFilter = '';
    selectionLookup = null;
    selectionToolbar = {
        visible: false,
        x: 0,
        y: 0,
        text: '',
        sectionId: '',
        percent: 0,
        textOffset: -1,
        length: 0,
    };
    selectionToolbarTimer = null;
    footnotePopup = {
        visible: false,
        html: '',
        targetId: '',
    };
    preferences = {
        readerPreferencesVersion,
        theme: 'dark',
        followAppTheme: false,
        readMode: 'scroll',
        pagedNavigation: 'tap',
        pagedDirection: 'vertical',
        showPageFootnotes: true,
        pageAnimation: 'soft',
        pageAnimationSpeed: 'normal',
        showStatusBar: true,
        statusBarClock: false,
        statusBarProgressBar: false,
        statusBarProgressPosition: 'bottom',
        statusBarRemaining: false,
        statusBarAlign: 'center',
        statusBarSize: 12,
        fontFamily: 'serif',
        fontSize: 18,
        lineHeight: 1.7,
        textAlign: 'justify',
        hyphens: false,
        letterSpacing: 0,
        paragraphIndent: 0,
        paragraphSpacing: 0.8,
        textShadow: false,
        contentWidth: 1040,
        contentWidthMode: 'viewport',
        backgroundImage: '',
        backgroundImageName: '',
        backgroundTransparentPages: false,
        backgroundTransparentStatus: false,
        pagedSpreadMode: 'single',
        dualPageGap: 28,
        pageVerticalPadding: 18,
        pageHorizontalPadding: 18,
        pagePaddingTop: 18,
        pagePaddingBottom: 22,
        pagePaddingLeft: 18,
        pagePaddingRight: 18,
        pageOuterGap: 28,
        pageOuterGapTop: 28,
        pageOuterGapBottom: 28,
        regularProfile: {},
        compactProfile: {},
        einkProfile: {
            readMode: 'paged',
            pagedNavigation: 'tap',
            pagedDirection: 'vertical',
            pageAnimation: 'none',
            pageAnimationSpeed: 'fast',
            showStatusBar: true,
            statusBarClock: false,
            statusBarProgressBar: false,
            statusBarProgressPosition: 'bottom',
            statusBarRemaining: false,
            statusBarAlign: 'center',
            statusBarSize: 12,
            fontFamily: 'serif',
            fontSize: 19,
            lineHeight: 1.8,
            textAlign: 'justify',
            hyphens: false,
            letterSpacing: 0,
            paragraphIndent: 0,
            paragraphSpacing: 0.8,
            textShadow: false,
            contentWidth: 920,
            contentWidthMode: 'fixed',
            backgroundTransparentPages: false,
            backgroundTransparentStatus: false,
            pagedSpreadMode: 'single',
            dualPageGap: 28,
            pageVerticalPadding: 18,
            pageHorizontalPadding: 18,
            pagePaddingTop: 18,
            pagePaddingBottom: 22,
            pagePaddingLeft: 18,
            pagePaddingRight: 18,
            pageOuterGap: 28,
            pageOuterGapTop: 28,
            pageOuterGapBottom: 28,
            einkContrast: 92,
            einkPaperTone: 94,
            einkInkTone: 10,
            regularProfile: {},
            compactProfile: {},
        },
    };
    defaultReaderPreferences = _.cloneDeep(this.preferences);
    preferenceBaseline = _.cloneDeep(this.preferences);
    pendingThemeChoice = null;
    progress = {
        percent: 0,
        sectionId: '',
        pageIndex: 0,
        textOffset: -1,
        textSnippet: '',
        updatedAt: '',
    };
    restorePending = false;
    restoreFromSavedProgress = false;
    saveProgressDebounced = null;
    savePreferencesDebounced = null;
    progressSavePromise = null;
    markingReadPromise = null;
    pendingReaderProgressUpload = false;
    readerProgressGeneration = 0;
    readerProgressRevision = 0;
    savedPercent = 0;
    seriesBook = null;
    readerLoadJobId = 0;
    readerRequestController = null;
    readerBackgroundMaxBytes = 4 * 1024 * 1024;
    statusClockText = '';
    statusClockTimer = null;
    profileReaderPreferencesApplied = false;
    localReaderBackground = null;
    readerBackgroundLoadSource = '';
    snapTimer = null;
    pageTurnTimer = null;
    pageTurnAnimating = false;
    pageTurnDirection = 1;
    pagePaddingPreviewEdge = '';
    pagePaddingPreviewTimer = null;
    mobileSpacingControl = 'pageBottom';
    mobileSettingsPanelHeight = 0;
    touchStartPoint = null;
    suppressSyntheticReaderClickUntil = 0;
    imageLayoutFrame = 0;
    pagedViewportFrame = 0;
    pagedViewportBuildQueued = false;
    pagedOrientationTimer = null;
    viewportRefreshFrame = 0;
    viewportResumeTimer = null;
    viewportResumePending = false;
    viewportResumeNeedsCalibration = false;
    viewportResumeGuardUntil = 0;
    pagedBuildInProgress = false;
    pagedBuildNeedsRefresh = false;
    pagedBuildOwnerJobId = 0;
    pagedBuildSignature = '';
    pagedBuildStage = 'idle';
    progressPersistPendingAfterPagedBuild = false;
    pagedBuildJobId = 0;
    pagedLayoutSignature = '';
    committedPagedContentSize = null;
    pagedDocumentDigest = null;
    pagedLayoutCache = new Map();
    pagedLayoutCacheLimit = 2;
    restoreProgressFrame = 0;
    compactChromePagedBuildPending = false;
    compactChromeAwaitingCalibration = false;
    compactChromeInitialTotalPages = 0;
    compactChromeLatestTotalPages = 0;
    compactChromeBuildSettleTimer = null;
    compactChromeBuildLastActivityAt = 0;
    compactChromeStatusHold = false;
    compactChromeViewportRefreshSuppressedUntil = 0;
    compactChromeTransitionId = 0;
    wakeLock = null;
    wakeLockSupported = false;
    wakeLockActive = false;
    wakeLockRequested = false;
    wakeLockError = '';
    profileWarningNotifiedKey = '';
    fontFamilyOptions = [
        {label: 'Serif', value: 'serif'},
        {label: 'Sans', value: 'sans'},
        {label: 'Mono', value: 'mono'},
        {label: 'System', value: 'system'},
    ];
    compactChromeStatusHoldTimer = null;
    compactChromeStatusHoldUntil = 0;
    boundReaderImages = new WeakSet();
    boundReaderLinks = new WeakSet();
    layoutRefreshing = false;
    layoutRefreshTimer = null;
    spacingReflowTimer = null;
    readerSettingsReflowPending = false;
    layoutRefreshStartedAt = 0;
    layoutRefreshReason = '';
    stableReaderStatus = {
        ready: false,
        progressPercent: 0,
        currentPage: 1,
        totalPages: 1,
        pageMeta: '',
        sectionMeta: '',
    };
    bottomCalibrationFrame = 0;
    bottomCalibrationTimer = null;
    bottomClipCalibrationPending = true;
    dynamicBottomClipCompensationCompact = 0;
    dynamicBottomClipCompensationRegular = 0;
    bottomClipCompensationGeometryKey = '';
    bottomClipCompensationPendingKey = '';
    bottomClipCompensationByGeometry = new Map();
    bottomClipCalibrationAttemptsByGeometry = new Map();
    bottomClipCalibrationSampleKey = '';
    bottomClipCalibrationSampleCount = 0;
    bottomClipCalibrationSampleOverflow = 0;
    bottomClipCalibrationSampleGeneration = 0;
    bottomClipGeometryChangedAt = 0;
    bottomClipViewportActivityAt = 0;
    bottomClipPageActivityAt = 0;
    pagedCommittedCalibrationKey = '';
    pagedCommittedCalibrationAt = 0;
    pagedCommittedCalibrationGeneration = 0;
    pagedTextMeasureCanvas = null;
    pagedTextMeasureContext = null;
    readerDebug = {
        measureAvailableHeight: 0,
        measureContentHeight: 0,
        measureOverflowPx: 0,
        liveSheetHeight: 0,
        liveSafeBottom: 0,
        liveTextBottom: 0,
        liveOverflowPx: 0,
        baseBottomClipCompensation: 0,
        totalBottomClipCompensation: 0,
        pagedContentSafetyInset: 0,
        paginationStats: null,
    };

    created() {
        if (!this.profileReaderPreferencesApplied)
            this.applyStoredReaderPreferences();

        this.handleBeforeUnload = () => {
            this.flushProgress();
        };
        this.handleFullscreenChange = () => {
            this.fullscreenActive = !!document.fullscreenElement;
            this.beginLayoutRefresh();
            this.requestBottomClipCalibration();
            this.runAfterLayoutRefreshPaint(() => {
                this.updateScrollerViewport();
                requestAnimationFrame(() => {
                    this.restoreProgress();
                    this.endLayoutRefresh(260);
                });
            });
        };
        this.handleWindowResize = () => {
            this.scheduleViewportRefresh();
        };
        this.handleVisualViewportResize = () => {
            this.scheduleViewportRefresh();
        };
        this.handleOrientationChange = () => {
            if (!this.readerActive || this.controlsOpen || !this.activePagedPage)
                return;

            this.clearPagedOrientation();
            // The screen can rotate before the browser reports the new viewport.
            // Some rotations keep the same viewport, so allow reading to resume in that case.
            this.pagedOrientationTimer = setTimeout(() => {
                this.pagedOrientationTimer = null;
                this.scheduleViewportRefresh();
            }, 500);
        };
        this.handleReaderKeydown = (event) => {
            if (!this.scanDocument) this.handleGlobalKeydown(event);
        };
        this.handleReaderSelectionChange = () => {
            this.scheduleReaderSelectionToolbarUpdate();
        };
        this.handleVisibilityChange = () => {
            if (document.visibilityState === 'hidden') {
                this.flushProgress();
                this.suspendViewportRefreshForVisibility();
                return;
            }
            if (document.visibilityState === 'visible') {
                this.resumeViewportRefreshAfterVisibility();
                if (this.wakeLockRequested)
                    this.requestWakeLock();// no await
            }
        };
        this.handlePageHide = () => {
            this.flushProgress();
        };

        this.saveProgressDebounced = _.debounce(() => {
            this.queuePersistProgress();// no await
        }, 800);

        this.savePreferencesDebounced = _.debounce(() => {
            this.persistPreferences().catch(error => {
                this.$root.stdDialog.alert(error.message, 'Не удалось сохранить настройки читалки');
            });
        }, 500);
    }

    mounted() {
        this.$root.globalAudio?.attach(this);
        this.goalClock = goalClock(()=>({owner:this.currentUserId,uid:this.bookUid,index:this.currentSectionIndex,
            ready:!!(this.currentUserId && this.config.profileAuthorized && this.config.clientApi?.features?.includes('readingGoals') && this.readerActive && !this.loading && !this.isStandaloneMode && this.bookUid)}),()=>this.$root.api,'text');
        window.addEventListener('beforeunload', this.handleBeforeUnload);
        document.addEventListener('fullscreenchange', this.handleFullscreenChange);
        window.addEventListener('resize', this.handleWindowResize);
        if ('onorientationchange' in window)
            window.addEventListener('orientationchange', this.handleOrientationChange);
        else
            window.screen.orientation?.addEventListener('change', this.handleOrientationChange);
        window.addEventListener('keydown', this.handleReaderKeydown);
        document.addEventListener('selectionchange', this.handleReaderSelectionChange);
        document.addEventListener('visibilitychange', this.handleVisibilityChange);
        window.addEventListener('pagehide', this.handlePageHide);
        this.startStatusClock();
        this.wakeLockSupported = !!(navigator && navigator.wakeLock && navigator.wakeLock.request);
        this.requestWakeLock();// no await
        if (window.visualViewport) {
            window.visualViewport.addEventListener('resize', this.handleVisualViewportResize);
        }
        this.handleFullscreenChange();
        this.$nextTick(() => {
            this.attachScrollerObserver();
            this.updateScrollerViewport();
            this.bindReaderLinkDelegation();
            this.bindReaderImageListeners();
        });
    }

    updated() {
        this.bindReaderLinkDelegation();
        this.scheduleBindReaderImageListeners();
    }

    activated() {
        this.$root.globalAudio?.attach(this);
        this.readerActive = true;
        this.scheduleBindReaderImageListeners();
        this.cacheReaderBackground();
    }

    deactivated() {
        this.$root.globalAudio?.detach(this);
        this.goalClock?.stop();
        this.readerActive = false;
        this.cancelReaderLoad();
        this.flushProgress();
        this.clearSnapTimer();
        this.clearSpacingReflowTimer();
        this.clearSearchInputTimer();
        this.dismissSelectionToolbar();
        this.closeFootnotePopup();
        clearTimeout(this.pageTurnTimer);
        if (this.savePreferencesDebounced && this.savePreferencesDebounced.flush)
            this.savePreferencesDebounced.flush();
    }

    beforeUnmount() {
        this.$root.globalAudio?.detach(this);
        this.goalClock?.dispose();
        this.readerActive = false;
        this.cancelReaderLoad();
        window.removeEventListener('beforeunload', this.handleBeforeUnload);
        document.removeEventListener('fullscreenchange', this.handleFullscreenChange);
        window.removeEventListener('resize', this.handleWindowResize);
        if ('onorientationchange' in window)
            window.removeEventListener('orientationchange', this.handleOrientationChange);
        else
            window.screen.orientation?.removeEventListener('change', this.handleOrientationChange);
        window.removeEventListener('keydown', this.handleReaderKeydown);
        document.removeEventListener('selectionchange', this.handleReaderSelectionChange);
        document.removeEventListener('visibilitychange', this.handleVisibilityChange);
        window.removeEventListener('pagehide', this.handlePageHide);
        if (window.visualViewport) {
            window.visualViewport.removeEventListener('resize', this.handleVisualViewportResize);
        }
        this.detachScrollerObserver();
        this.clearSnapTimer();
        this.clearSpacingReflowTimer();
        this.clearSearchInputTimer();
        this.dismissSelectionToolbar();
        this.closeFootnotePopup();
        this.clearReaderReflowAnchorHighlight();
        if (this.pagePaddingPreviewTimer) {
            clearTimeout(this.pagePaddingPreviewTimer);
            this.pagePaddingPreviewTimer = null;
        }
        clearTimeout(this.pageTurnTimer);
        this.stopStatusClock();
        if (this.imageLayoutFrame) {
            cancelAnimationFrame(this.imageLayoutFrame);
            this.imageLayoutFrame = 0;
        }
        if (this.pagedViewportFrame) {
            cancelAnimationFrame(this.pagedViewportFrame);
            this.pagedViewportFrame = 0;
        }
        this.pagedViewportBuildQueued = false;
        this.pagedLayoutCache.clear();
        if (this.viewportRefreshFrame) {
            cancelAnimationFrame(this.viewportRefreshFrame);
            this.viewportRefreshFrame = 0;
        }
        if (this.viewportResumeTimer) {
            clearTimeout(this.viewportResumeTimer);
            this.viewportResumeTimer = null;
        }
        this.viewportResumePending = false;
        this.viewportResumeNeedsCalibration = false;
        this.viewportResumeGuardUntil = 0;
        if (this.bottomCalibrationFrame) {
            cancelAnimationFrame(this.bottomCalibrationFrame);
            this.bottomCalibrationFrame = 0;
        }
        if (this.bottomCalibrationTimer) {
            clearTimeout(this.bottomCalibrationTimer);
            this.bottomCalibrationTimer = null;
        }
        if (this.layoutRefreshTimer) {
            clearTimeout(this.layoutRefreshTimer);
            this.layoutRefreshTimer = null;
        }
        this.clearPagedOrientation();
        if (this.compactChromeStatusHoldTimer) {
            clearTimeout(this.compactChromeStatusHoldTimer);
            this.compactChromeStatusHoldTimer = null;
        }
        if (this.compactChromeBuildSettleTimer) {
            clearTimeout(this.compactChromeBuildSettleTimer);
            this.compactChromeBuildSettleTimer = null;
        }
        if (this.restoreProgressFrame) {
            cancelAnimationFrame(this.restoreProgressFrame);
            this.restoreProgressFrame = 0;
        }
        if (this.bindImageListenersFrame) {
            cancelAnimationFrame(this.bindImageListenersFrame);
            this.bindImageListenersFrame = 0;
        }
        this.unbindReaderLinkDelegation();
        if (this.htmlSearchTextCache)
            this.htmlSearchTextCache.clear();
        this._pagedHighlightBaseOffsetsCache = null;
        this.flushProgress();
        if (this.savePreferencesDebounced && this.savePreferencesDebounced.flush)
            this.savePreferencesDebounced.flush();
        this.releaseWakeLock();// no await
    }

    get bookUid() {
        return String(this.$route.query.bookUid || this.$route.params.bookUid || '').trim();
    }

    get isStandaloneMode() {
        return !!(this.standaloneSource && String(this.standaloneSource.fb2 || '').trim());
    }

    get browserSpeechSupported() {
        return typeof window !== 'undefined' && require('./browserSpeech').supported(window);
    }

    get serverSpeechAvailable() { return !!(this.config.ttsEnabled && !this.isStandaloneMode); }

    get canUseReaderAudio() { return this.browserSpeechSupported || this.serverSpeechAvailable; }

    get config() {
        return this.$store.state.config || {};
    }

    get settings() {
        return this.$store.state.settings || {};
    }

    get currentUserId() {
        return this.settings.currentUserId || this.config.currentUserId || '';
    }

    get hasReaderProfileAccessToken() {
        const api = this.$root && this.$root.api ? this.$root.api : null;
        return !!String(
            this.settings.profileAccessToken
            || (api && api.profileAccessToken)
            || '',
        ).trim();
    }

    get currentSelectedProfile() {
        const users = this.config.userProfiles || [];
        return users.find((item) => item.id === this.currentUserId) || this.config.currentUserProfile || null;
    }

    get currentProfileReaderPreferences() {
        const current = this.config.currentUserProfile;
        return this.config.profileAuthorized && current?.id === this.currentUserId && !current.anonymousProfile
            ? current.readerPreferences || {} : null;
    }

    get readerSessionKey() {
        return JSON.stringify([this.currentUserId, !!this.currentProfileReaderPreferences]);
    }

    get profileFollowAppTheme() {
        const prefs = this.currentProfileReaderPreferences;
        return prefs ? prefs.followAppTheme === true : null;
    }

    get readerProfileNeedsLogin() {
        const current = this.currentSelectedProfile;
        return !!(this.currentUserId && current && current.requiresLogin && !this.config.profileAuthorized);
    }

    get readerAnonymousProfile() {
        const current = this.currentSelectedProfile;
        return !!(current && current.anonymousProfile);
    }

    get readerProfileMissing() {
        return !!((!this.currentUserId || this.readerAnonymousProfile) && Array.isArray(this.config.userProfiles) && this.config.userProfiles.length);
    }

    get readerProfileWarningVisible() {
        return !this.isStandaloneMode && (this.readerProfileNeedsLogin || this.readerProfileMissing);
    }

    get readerProfileCanLogin() {
        return !!(this.readerProfileNeedsLogin || this.readerAnonymousProfile || (!this.currentUserId && Array.isArray(this.config.userProfiles) && this.config.userProfiles.length));
    }

    get readerProfileChipLabel() {
        const current = this.currentSelectedProfile;
        if (!current)
            return this.uiText.profileNotSelected;
        const profileName = current.name || this.uiText.profile;
        if (this.isCompactLayout) {
            if (this.readerProfileCanLogin)
                return this.uiText.profileLoginAction;
            return profileName;
        }
        if (this.readerAnonymousProfile)
            return `${profileName}: ${this.uiText.profileLoginAction}`;
        if (this.readerProfileCanLogin)
            return `${current.name || this.uiText.profile}: ${this.uiText.profileNeedsLoginShort}`;
        if (this.config.profileAuthorized)
            return profileName;
        return `${current.name || this.uiText.profile}: ${this.uiText.profileOpenShort}`;
    }

    get readerProfileChipClass() {
        if (!this.currentSelectedProfile)
            return 'reader-profile-chip--missing';
        if (this.readerProfileCanLogin)
            return 'reader-profile-chip--locked';
        if (this.config.profileAuthorized)
            return 'reader-profile-chip--authorized';
        return 'reader-profile-chip--open';
    }

    get readerProfileChipIcon() {
        if (!this.currentSelectedProfile)
            return 'la la-user-slash';
        if (this.readerProfileCanLogin)
            return 'la la-user-lock';
        if (this.config.profileAuthorized)
            return 'la la-user-check';
        return 'la la-user';
    }

    get readerHomeCanLogin() {
        return !!this.readerProfileCanLogin;
    }

    get readerSourceKey() {
        if (!this.readerActive || (!this.isStandaloneMode && this.$route.path !== '/reader')) return '';
        if (this.isStandaloneMode) {
            const source = (this.standaloneSource || {});
            return `standalone:${String(source.sourceKey || source.fileName || source.title || source.fb2 || '').slice(0, 256)}`;
        }

        return this.bookUid ? `book:${this.bookUid}:${this.readerSessionKey}` : `reader-home:${this.readerSessionKey}`;
    }

    get readerHeaderTitle() {
        return this.bookUid || this.isStandaloneMode ? (this.title || this.uiText.readerHomeTitle) : this.uiText.readerHomeTitle;
    }

    get readerHeaderSubtitle() {
        return this.bookUid || this.isStandaloneMode ? this.authorLine : this.readerHomeSubtitle;
    }

    get readerHomeAuthorized() {
        const current = this.currentSelectedProfile;
        return !!(current && !this.readerAnonymousProfile && (!current.requiresLogin || this.config.profileAuthorized));
    }

    get readerHomeSubtitle() {
        const current = this.currentSelectedProfile;
        if (!current)
            return this.uiText.profileSelectReaderHint;
        if (this.readerAnonymousProfile)
            return this.uiText.profileSelectReaderHint;
        if (this.readerProfileNeedsLogin)
            return this.uiText.profileLoginReaderHint;
        return current.name ? `${this.uiText.profile}: ${current.name}` : this.uiText.continueReading;
    }

    get readerHomeEmptyText() {
        if (!this.currentUserId || this.readerAnonymousProfile)
            return this.uiText.profileSelectReaderHint;
        if (this.readerProfileNeedsLogin)
            return this.uiText.profileLoginReaderHint;
        if (String(this.readerHomeSearch || '').trim())
            return this.uiText.readerHomeSearchEmptyText;
        if (this.readerHomeFilter === 'read')
            return this.uiText.readerHomeReadEmptyText;
        if (this.readerHomeFilter === 'hidden')
            return this.uiText.readerHomeHiddenEmptyText;
        return this.uiText.readerHomeEmptyText;
    }

    get readerHomeFilterOptions() {
        return [
            {value: 'reading', label: this.uiText.readerHomeFilterReading},
            {value: 'read', label: this.uiText.readerHomeFilterRead},
            {value: 'hidden', label: this.uiText.readerHomeFilterHidden},
            {value: 'all', label: this.uiText.readerHomeFilterAll},
        ];
    }

    get readerHomeSortOptions() {
        return [
            {value: 'updatedDesc', label: this.uiText.readerHomeSortUpdatedDesc},
            {value: 'updatedAsc', label: this.uiText.readerHomeSortUpdatedAsc},
            {value: 'titleAsc', label: this.uiText.readerHomeSortTitle},
            {value: 'authorAsc', label: this.uiText.readerHomeSortAuthor},
            {value: 'progressDesc', label: this.uiText.readerHomeSortProgressDesc},
            {value: 'progressAsc', label: this.uiText.readerHomeSortProgressAsc},
        ];
    }

    get readerDebugEnabled() {
        return ['1', 'true', 'yes', 'on'].includes(String(this.$route.query.debugReader || '').trim().toLowerCase());
    }

    get readerFollowAppTheme() {
        if (this.config.profileAuthorized && !this.readerAnonymousProfile)
            return this.preferences.followAppTheme === true;
        return !!this.settings.readerFollowAppTheme;
    }

    get effectiveReaderTheme() {
        return uiThemes.resolveReaderThemeForApp(
            this.preferences.theme,
            this.readerFollowAppTheme,
            !!this.$q?.dark?.isActive,
            this.settings.uiTheme,
        );
    }

    get isDarkReaderTheme() {
        if (this.readerFollowAppTheme)
            return !!this.$q?.dark?.isActive;
        return uiThemes.DARK_READER_THEMES.has(this.effectiveReaderTheme);
    }

    get readerThemeClass() {
        return `reader-theme-${this.effectiveReaderTheme}`;
    }

    get readerBackgroundClass() {
        const hasBackground = !!String(this.preferences.backgroundImage || '').trim();
        return {
            'reader-page--background-image': hasBackground,
            'reader-page--transparent-pages': hasBackground && !!this.activePreferences.backgroundTransparentPages,
            'reader-page--transparent-status': hasBackground && !!this.activePreferences.backgroundTransparentStatus,
            'reader-page--text-shadow': !!this.activePreferences.textShadow,
        };
    }

    get readerDebugPreferenceOverrides() {
        if (!this.readerDebugEnabled)
            return {};

        const query = (this.$route && this.$route.query ? this.$route.query : {});
        const readMode = String(query.debugReadMode || '').trim().toLowerCase();
        const pagedDirection = String(query.debugPagedDirection || '').trim().toLowerCase();
        const result = {};

        if (readMode === 'paged' || readMode === 'scroll')
            result.readMode = readMode;
        if (pagedDirection === 'horizontal' || pagedDirection === 'vertical')
            result.pagedDirection = pagedDirection;

        return result;
    }

    get activePreferences() {
        const basePreferences = (this.effectiveReaderTheme === 'eink')
            ? Object.assign({}, this.preferences, this.preferences.einkProfile || {})
            : this.preferences;
        return Object.assign(
            {},
            basePreferences,
            this.getDeviceScopedReaderPreferences(basePreferences),
            this.readerDebugPreferenceOverrides,
        );
    }

    get activeReaderDeviceProfileKey() {
        return this.isCompactLayout ? 'compactProfile' : 'regularProfile';
    }

    getDeviceScopedReaderPreferences(preferences = {}) {
        const profile = preferences && preferences[this.activeReaderDeviceProfileKey];
        return (profile && typeof profile === 'object') ? profile : {};
    }

    layoutSignatureForPreferences(prefs = {}) {
        return readerProgressUtils.layoutSignatureForPreferences(prefs, this.isCompactLayout);
    }

    updateStatusClock() {
        const date = new Date();
        this.statusClockText = date.toLocaleTimeString('ru-RU', {
            hour: '2-digit',
            minute: '2-digit',
        });
    }

    startStatusClock() {
        this.stopStatusClock();
        this.updateStatusClock();
        this.statusClockTimer = setInterval(() => this.updateStatusClock(), 30000);
    }

    stopStatusClock() {
        if (!this.statusClockTimer)
            return;

        clearInterval(this.statusClockTimer);
        this.statusClockTimer = null;
    }

    normalizeFontFamily(value = '') {
        return readerProgressUtils.normalizeFontFamily(value);
    }

    get selectedFontFamily() {
        return this.normalizeFontFamily(this.activePreferences.fontFamily);
    }

    get readerFontFamilyCss() {
        switch (this.selectedFontFamily) {
            case 'sans':
                return 'Inter, Arial, Helvetica, sans-serif';
            case 'mono':
                return '"Cascadia Mono", "SFMono-Regular", Consolas, "Liberation Mono", monospace';
            case 'system':
                return 'system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Arial, sans-serif';
            case 'serif':
            default:
                return 'Georgia, "Times New Roman", Times, serif';
        }
    }

    async requestWakeLock() {
        this.wakeLockRequested = true;
        this.wakeLockError = '';
        if (!this.wakeLockSupported || document.visibilityState !== 'visible')
            return false;

        try {
            if (this.wakeLock)
                return true;

            this.wakeLock = await navigator.wakeLock.request('screen');
            this.wakeLockActive = true;
            this.wakeLock.addEventListener('release', () => {
                this.wakeLock = null;
                this.wakeLockActive = false;
            });
            return true;
        } catch (e) {
            this.wakeLockError = e.message || String(e);
            this.wakeLock = null;
            this.wakeLockActive = false;
            return false;
        }
    }

    async releaseWakeLock() {
        this.wakeLockRequested = false;
        const lock = this.wakeLock;
        this.wakeLock = null;
        this.wakeLockActive = false;
        if (lock && typeof lock.release === 'function') {
            try {
                await lock.release();
            } catch (e) {
                //
            }
        }
    }

    get readerAppPaletteStyle() {
        // The reader route has no catalog CSS variables. Use the same palette for the page and its dialogs.
        const {palette} = uiThemes.resolveThemeTokens(this.settings.uiTheme, this.isDarkReaderTheme, this.settings.uiAccent);
        return {
            '--reader-bg': palette.bg,
            '--reader-surface': palette.surface,
            '--reader-surface-2': palette.surface2,
            '--reader-text': palette.text,
            '--reader-muted': palette.muted,
            '--reader-border': palette.border,
            '--reader-accent': palette.primary,
            '--reader-accent-soft': 'color-mix(in srgb, var(--reader-accent) 12%, transparent)',
        };
    }

    get readerThemeStyle() {
        const backgroundStyle = this.readerBackgroundStyle;
        if (this.readerFollowAppTheme)
            return {...this.readerAppPaletteStyle, ...backgroundStyle};
        if (this.effectiveReaderTheme !== 'eink')
            return backgroundStyle;
        return {...this.readerEinkPaletteStyle, ...backgroundStyle};
    }

    get readerEinkPaletteStyle() {
        const contrast = Math.max(72, Math.min(100, Number(this.activePreferences.einkContrast || 92) || 92));
        const paperTone = Math.max(84, Math.min(99, Number(this.activePreferences.einkPaperTone || 94) || 94));
        const inkTone = Math.max(4, Math.min(26, Number(this.activePreferences.einkInkTone || 10) || 10));
        const accentSoftAlpha = Math.max(0.03, Math.min(0.16, (100 - contrast) / 240));
        const borderAlpha = Math.max(0.1, Math.min(0.28, (contrast - 60) / 160));
        const mutedTone = Math.max(28, Math.min(48, inkTone + 24));

        return {
            '--reader-eink-bg': `hsl(48 18% ${Math.max(80, paperTone - 4)}%)`,
            '--reader-eink-surface': `hsl(48 20% ${paperTone}%)`,
            '--reader-eink-surface-2': `hsl(48 16% ${Math.max(82, paperTone - 5)}%)`,
            '--reader-eink-text': `hsl(40 10% ${inkTone}%)`,
            '--reader-eink-muted': `hsl(40 8% ${mutedTone}%)`,
            '--reader-eink-border': `rgba(20, 20, 20, ${borderAlpha.toFixed(3)})`,
            '--reader-eink-accent-soft': `rgba(20, 20, 20, ${accentSoftAlpha.toFixed(3)})`,
        };
    }

    get readerBackgroundStyle() {
        let image = String(this.preferences.backgroundImage || '').trim();
        if (!image)
            return {};

        if (this.localReaderBackground?.source === image) image = this.localReaderBackground.data;
        else if (this.isReaderBackgroundPath(image)) return {};

        const overlay = this.isDarkReaderTheme
            ? 'rgba(18, 23, 27, 0.58)'
            : 'rgba(248, 241, 229, 0.46)';

        return {
            '--reader-background-image': `url(${JSON.stringify(image)})`,
            '--reader-background-overlay': overlay,
        };
    }

    get readerDialogStyle() {
        if (this.readerFollowAppTheme)
            return this.readerAppPaletteStyle;
        const theme = this.effectiveReaderTheme;
        if (theme === 'eink') {
            const themeStyle = this.readerEinkPaletteStyle;
            return Object.assign({}, themeStyle, {
                '--reader-bg': themeStyle['--reader-eink-bg'],
                '--reader-surface': themeStyle['--reader-eink-surface'],
                '--reader-surface-2': themeStyle['--reader-eink-surface-2'],
                '--reader-text': themeStyle['--reader-eink-text'],
                '--reader-muted': themeStyle['--reader-eink-muted'],
                '--reader-border': themeStyle['--reader-eink-border'],
                '--reader-accent': themeStyle['--reader-eink-text'],
                '--reader-accent-soft': themeStyle['--reader-eink-accent-soft'],
            });
        }

        if (theme === 'oled') {
            return {
                '--reader-bg': '#000000',
                '--reader-surface': '#0a0c0f',
                '--reader-surface-2': '#14181e',
                '--reader-text': '#d6dbe0',
                '--reader-muted': '#8a96a3',
                '--reader-border': 'rgba(150, 166, 184, 0.2)',
                '--reader-accent': '#58b4ff',
                '--reader-accent-soft': 'rgba(88, 180, 255, 0.14)',
            };
        }

        if (theme === 'warm-dark') {
            return {
                '--reader-bg': '#1a140f',
                '--reader-surface': '#231b14',
                '--reader-surface-2': '#2f241b',
                '--reader-text': '#e8dac4',
                '--reader-muted': '#b59f84',
                '--reader-border': 'rgba(210, 180, 144, 0.2)',
                '--reader-accent': '#e5a467',
                '--reader-accent-soft': 'rgba(229, 164, 103, 0.14)',
            };
        }

        if (theme === 'sepia') {
            return {
                '--reader-bg': '#f4ecdd',
                '--reader-surface': '#fbf6ec',
                '--reader-surface-2': '#efe4d2',
                '--reader-text': '#402f20',
                '--reader-muted': '#7c6855',
                '--reader-border': 'rgba(64, 47, 32, 0.16)',
                '--reader-accent': '#b76a2c',
                '--reader-accent-soft': 'rgba(183, 106, 44, 0.12)',
            };
        }

        if (theme === 'light') {
            return {
                '--reader-bg': '#f7fafc',
                '--reader-surface': '#ffffff',
                '--reader-surface-2': '#eef3f7',
                '--reader-text': '#1f2a33',
                '--reader-muted': '#60707d',
                '--reader-border': 'rgba(96, 112, 125, 0.18)',
                '--reader-accent': '#0f9f8f',
                '--reader-accent-soft': 'rgba(15, 159, 143, 0.12)',
            };
        }

        return {
            '--reader-bg': '#12171b',
            '--reader-surface': '#182127',
            '--reader-surface-2': '#222c33',
            '--reader-text': '#edf2f5',
            '--reader-muted': '#9db0bc',
            '--reader-border': 'rgba(157, 176, 188, 0.22)',
            '--reader-accent': '#5eead4',
            '--reader-accent-soft': 'rgba(94, 234, 212, 0.12)',
        };
    }

    get readerDialogSurfaceStyle() {
        return Object.assign({}, this.readerDialogStyle, {
            background: 'var(--reader-surface)',
            color: 'var(--reader-text)',
        });
    }

    get readerAnnotationStyle() {
        return {
            fontFamily: this.readerFontFamilyCss,
            fontSize: `${this.activePreferences.fontSize}px`,
            lineHeight: String(this.activePreferences.lineHeight),
        };
    }

    get readerNotifyOptions() {
        return {
            color: 'white',
            icon: 'la la-bookmark',
            iconColor: 'var(--reader-text)',
            messageColor: 'var(--reader-text)',
            captionColor: 'var(--reader-text)',
            position: (this.isCompactLayout ? 'bottom' : 'top-right'),
            textColor: 'black',
            style: `
                background: var(--reader-surface);
                color: var(--reader-text);
                border: 1px solid var(--reader-border);
                border-radius: 18px;
                box-shadow: 0 18px 42px rgba(0, 0, 0, 0.18);
            `,
        };
    }

    get progressPercent() {
        return readingPercent(this.progress.percent);
    }

    get shouldUseStableReaderStatus() {
        return !!(this.stableReaderStatus.ready && (this.layoutRefreshing || this.isPagedBuildPending));
    }

    get displayProgressPercent() {
        return this.shouldUseStableReaderStatus ? this.stableReaderStatus.progressPercent : this.progressPercent;
    }

    get readerProgressLabel() {
        return `${this.uiText.readPrefix} ${this.displayProgressPercent}%`;
    }

    get isBookMarkedRead() {
        return this.progressPercent >= 100;
    }


    get uiText() {
        return {
            back: '\u041d\u0430\u0437\u0430\u0434',
            myPlaces: '\u041c\u043e\u0438 \u043c\u0435\u0441\u0442\u0430',
            continueReading: '\u041f\u0440\u043e\u0434\u043e\u043b\u0436\u0438\u0442\u044c',
            bookmarks: '\u0417\u0430\u043a\u043b\u0430\u0434\u043a\u0438',
            notes: '\u0417\u0430\u043c\u0435\u0442\u043a\u0438',
            readerHelp: '\u041a\u0430\u043a \u0447\u0438\u0442\u0430\u0442\u044c',
            searchTitle: '\u041f\u043e\u0438\u0441\u043a \u043f\u043e \u0442\u0435\u043a\u0441\u0442\u0443',
            searchPlaceholder: '\u041d\u0430\u0439\u0442\u0438 \u0444\u0440\u0430\u0437\u0443 \u0438\u043b\u0438 \u0441\u043b\u043e\u0432\u043e',
            searchPrev: '\u041d\u0430\u0437\u0430\u0434',
            searchNext: '\u0414\u0430\u043b\u044c\u0448\u0435',
            searchEmpty: '\u0421\u043e\u0432\u043f\u0430\u0434\u0435\u043d\u0438\u0439 \u043d\u0435\u0442.',
            searchHint: '\u041f\u043e\u0438\u0441\u043a \u0438\u0449\u0435\u0442 \u043f\u043e \u0443\u0436\u0435 \u0440\u0430\u0437\u0431\u0438\u0442\u044b\u043c \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u0430\u043c.',
            helpMobileIntro: '\u041c\u043e\u0431\u0438\u043b\u044c\u043d\u044b\u0439 \u0440\u0435\u0436\u0438\u043c',
            helpDesktopIntro: '\u0414\u0435\u0441\u043a\u0442\u043e\u043f\u043d\u044b\u0439 \u0440\u0435\u0436\u0438\u043c',
            bookmark: '\u0417\u0430\u043a\u043b\u0430\u0434\u043a\u0430',
            readShort: '\u041f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043e',
            unreadShort: '\u0421\u043d\u044f\u0442\u044c',
            noBookmarks: '\u0423 \u044d\u0442\u043e\u0439 \u043a\u043d\u0438\u0433\u0438 \u043f\u043e\u043a\u0430 \u043d\u0435\u0442 \u0440\u0443\u0447\u043d\u044b\u0445 \u0437\u0430\u043a\u043b\u0430\u0434\u043e\u043a.',
            noNotes: '\u0417\u0430\u043c\u0435\u0442\u043e\u043a \u043f\u043e\u043a\u0430 \u043d\u0435\u0442.',
            newPlace: '\u041d\u043e\u0432\u043e\u0435 \u043c\u0435\u0441\u0442\u043e',
            noteLabel: '\u0417\u0430\u043c\u0435\u0442\u043a\u0430',
            simpleBookmark: '\u041f\u0440\u043e\u0441\u0442\u0430\u044f \u0437\u0430\u043a\u043b\u0430\u0434\u043a\u0430',
            saveAsNote: '\u0421\u043e\u0445\u0440\u0430\u043d\u0438\u0442\u044c \u043a\u0430\u043a \u0437\u0430\u043c\u0435\u0442\u043a\u0443',
            readPrefix: '\u041f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043e',
            bookmarkAdded: '\u0417\u0430\u043a\u043b\u0430\u0434\u043a\u0430 \u0434\u043e\u0431\u0430\u0432\u043b\u0435\u043d\u0430',
            noteSaved: '\u0417\u0430\u043c\u0435\u0442\u043a\u0430 \u0441\u043e\u0445\u0440\u0430\u043d\u0435\u043d\u0430',
            readMarked: '\u041a\u043d\u0438\u0433\u0430 \u043f\u043e\u043c\u0435\u0447\u0435\u043d\u0430 \u043f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043d\u043e\u0439',
            readUnmarked: '\u041e\u0442\u043c\u0435\u0442\u043a\u0430 \u043f\u0440\u043e\u0447\u0438\u0442\u0430\u043d\u043e \u0441\u043d\u044f\u0442\u0430',
            bookmarkTitle: '\u0417\u0430\u043a\u043b\u0430\u0434\u043a\u0430',
            error: '\u041e\u0448\u0438\u0431\u043a\u0430',
            profileLoginRequired: '\u0412\u043e\u0439\u0442\u0438 \u0432 \u043f\u0440\u043e\u0444\u0438\u043b\u044c',
            profileNotSelected: '\u041f\u0440\u043e\u0444\u0438\u043b\u044c \u043d\u0435 \u0432\u044b\u0431\u0440\u0430\u043d',
            profileLoginReaderHint: '\u0412\u043e\u0439\u0434\u0438\u0442\u0435, \u0447\u0442\u043e\u0431\u044b \u0441\u043e\u0445\u0440\u0430\u043d\u044f\u0442\u044c \u043b\u0438\u0447\u043d\u044b\u0439 \u043f\u0440\u043e\u0433\u0440\u0435\u0441\u0441.',
            profileSelectReaderHint: '\u0412\u044b\u0431\u0435\u0440\u0438\u0442\u0435 \u043f\u0440\u043e\u0444\u0438\u043b\u044c, \u0447\u0442\u043e\u0431\u044b \u0441\u043e\u0445\u0440\u0430\u043d\u044f\u0442\u044c \u043b\u0438\u0447\u043d\u044b\u0439 \u043f\u0440\u043e\u0433\u0440\u0435\u0441\u0441 \u0447\u0442\u0435\u043d\u0438\u044f.',
            profileLoginAction: '\u0412\u043e\u0439\u0442\u0438',
            profile: '\u041f\u0440\u043e\u0444\u0438\u043b\u044c',
            profileNeedsLoginShort: 'нужен вход',
            profileLoggedInShort: 'вход выполнен',
            profileOpenShort: 'без пароля',
            refresh: '\u041e\u0431\u043d\u043e\u0432\u0438\u0442\u044c',
            readerWebApp: 'INPX Reader',
            readerHomeTitle: '\u0427\u0438\u0442\u0430\u043b\u043a\u0430',
            readerHomeEmptyTitle: '\u041d\u0435\u0442 \u043a\u043d\u0438\u0433 \u0432 \u0447\u0442\u0435\u043d\u0438\u0438',
            readerHomeEmptyText: '\u041e\u0442\u043a\u0440\u043e\u0439\u0442\u0435 \u043a\u043d\u0438\u0433\u0443 \u0438\u0437 \u043a\u0430\u0442\u0430\u043b\u043e\u0433\u0430, \u0438 \u043e\u043d\u0430 \u043f\u043e\u044f\u0432\u0438\u0442\u0441\u044f \u0437\u0434\u0435\u0441\u044c.',
            readerHomeSearchPlaceholder: 'Быстрый поиск по своим книгам',
            readerHomeSearchEmptyText: 'По этому запросу в выбранном разделе ничего не найдено.',
            readerHomeUnavailableText: 'Прогресс сохранён, но книга не найдена в текущей библиотеке. Проверьте выбранную библиотеку и её INPX-индекс.',
            readerHomeReadEmptyText: 'Здесь появятся книги, вручную отмеченные прочитанными или дочитанные до конца.',
            readerHomeHiddenEmptyText: 'Скрытых книг нет. Если убрать книгу из чтения, её можно будет вернуть отсюда.',
            readerHomeFilterReading: 'Читаю',
            readerHomeFilterRead: 'Прочитано',
            readerHomeFilterHidden: 'Скрыто',
            readerHomeFilterAll: 'Все',
            readerHomeSortUpdatedDesc: 'Сначала новые',
            readerHomeSortUpdatedAsc: 'Сначала старые',
            readerHomeSortTitle: 'По названию',
            readerHomeSortAuthor: 'По автору',
            readerHomeSortProgressDesc: 'Прогресс по убыванию',
            readerHomeSortProgressAsc: 'Прогресс по возрастанию',
            resetReaderProgress: 'Сбросить прогресс',
            resetReaderProgressAction: 'Сбросить',
            resetReaderProgressConfirm: 'Сбросить все позиции чтения профиля «{profile}»? Книги исчезнут из разделов «Читаю», «Прочитано» и «Скрыто». Закладки и настройки читалки останутся.',
            resetReaderProgressSuccess: 'Прогресс чтения сброшен',
            openBook: 'Открыть',
            restoreToReading: 'Вернуть',
            restoreReadingSuccess: 'Книга возвращена в чтение',
            removeFromReading: 'Скрыть',
            removeReadingConfirm: 'Скрыть книгу «{title}»? Её можно будет вернуть из раздела «Скрыто».',
            removeReadingSuccess: 'Книга перемещена в «Скрыто»',
            untitledBook: '\u0411\u0435\u0437 \u043d\u0430\u0437\u0432\u0430\u043d\u0438\u044f',
            series: '\u0421\u0435\u0440\u0438\u044f',
            themeDark: '\u0422\u0451\u043c\u043d\u0430\u044f',
            themeOled: 'AMOLED',
            themeWarmDark: '\u0422\u0451\u043f\u043b\u0430\u044f \u043d\u043e\u0447\u044c',
            themeSepia: '\u0421\u0435\u043f\u0438\u044f',
            themeLight: '\u0421\u0432\u0435\u0442\u043b\u0430\u044f',
            themeEink: 'eink',
            controlsFollowAppTheme: '\u0421\u043b\u0435\u0434\u043e\u0432\u0430\u0442\u044c \u0437\u0430 \u0442\u0435\u043c\u043e\u0439 \u043f\u0440\u0438\u043b\u043e\u0436\u0435\u043d\u0438\u044f',
            readModeScroll: '\u041b\u0435\u043d\u0442\u0430',
            readModePages: '\u0421\u0442\u0440\u0430\u043d\u0438\u0446\u044b',
            widthFixed: '\u0424\u0438\u043a\u0441',
            widthViewport: '\u042d\u043a\u0440\u0430\u043d',
            textShadowOn: '\u0422\u0435\u043d\u044c \u0431\u0443\u043a\u0432',
            textShadowOff: '\u0411\u0435\u0437 \u0442\u0435\u043d\u0438',
            spreadSingle: '1 \u0441\u0442\u0440.',
            spreadDual: '2 \u0441\u0442\u0440.',
            pageGap: '\u0426\u0435\u043d\u0442\u0440',
            pageVerticalPadding: '\u0412\u0435\u0440\u0445/\u043d\u0438\u0437',
            pageHorizontalPadding: '\u041a\u0440\u0430\u044f',
            pageOuterGap: '\u042d\u043a\u0440\u0430\u043d \u0432\u0435\u0440\u0445/\u043d\u0438\u0437',
            pagePaddingTop: '\u041b\u0438\u0441\u0442 \u0441\u0432\u0435\u0440\u0445\u0443',
            pagePaddingBottom: '\u041b\u0438\u0441\u0442 \u0441\u043d\u0438\u0437\u0443',
            pagePaddingLeft: '\u041b\u0438\u0441\u0442 \u0441\u043b\u0435\u0432\u0430',
            pagePaddingRight: '\u041b\u0438\u0441\u0442 \u0441\u043f\u0440\u0430\u0432\u0430',
            pageOuterGapTop: '\u042d\u043a\u0440\u0430\u043d \u0441\u0432\u0435\u0440\u0445\u0443',
            pageOuterGapBottom: '\u042d\u043a\u0440\u0430\u043d \u0441\u043d\u0438\u0437\u0443',
            pageOuterGapLeft: '\u042d\u043a\u0440\u0430\u043d \u0441\u043b\u0435\u0432\u0430',
            pageOuterGapRight: '\u042d\u043a\u0440\u0430\u043d \u0441\u043f\u0440\u0430\u0432\u0430',
            controlsText: '\u0422\u0435\u043a\u0441\u0442',
            controlsPage: '\u0421\u0442\u0440\u0430\u043d\u0438\u0446\u0430',
            controlsBackground: '\u0424\u043e\u043d',
            controlsStatus: '\u0421\u0442\u0430\u0442\u0443\u0441',
            controlsReset: '\u0421\u0431\u0440\u043e\u0441',
            controlsView: '\u0412\u0438\u0434',
            controlsTheme: '\u0422\u0435\u043c\u0430',
            controlsFont: '\u0428\u0440\u0438\u0444\u0442',
            controlsTypography: '\u0422\u0435\u043a\u0441\u0442',
            controlsFontSize: '\u0420\u0430\u0437\u043c\u0435\u0440 \u0448\u0440\u0438\u0444\u0442\u0430',
            controlsLineHeight: '\u041c\u0435\u0436\u0434\u0443\u0441\u0442\u0440\u043e\u0447\u0438\u0435',
            controlsTextShadow: '\u0422\u0435\u043d\u044c',
            controlsWidth: '\u0428\u0438\u0440\u0438\u043d\u0430',
            controlsTextWidth: '\u0428\u0438\u0440\u0438\u043d\u0430 \u0442\u0435\u043a\u0441\u0442\u0430',
            controlsTextWidthMode: '\u0420\u0435\u0436\u0438\u043c \u0448\u0438\u0440\u0438\u043d\u044b',
            controlsInk: 'E-ink',
            controlsMode: '\u0420\u0435\u0436\u0438\u043c \u0447\u0442\u0435\u043d\u0438\u044f',
            controlsReadMode: '\u0424\u043e\u0440\u043c\u0430\u0442',
            controlsPageFlow: '\u041b\u0438\u0441\u0442\u0430\u043d\u0438\u0435',
            controlsSpread: '\u0420\u0430\u0437\u0432\u043e\u0440\u043e\u0442',
            pageFootnotes: 'Сноски внизу страницы',
            controlsSpacing: '\u041e\u0442\u0441\u0442\u0443\u043f\u044b',
            controlsAnimation: '\u0410\u043d\u0438\u043c\u0430\u0446\u0438\u044f',
            controlsAnimationType: '\u042d\u0444\u0444\u0435\u043a\u0442',
            controlsAnimationSpeed: '\u0421\u043a\u043e\u0440\u043e\u0441\u0442\u044c',
            controlsBackgroundImage: '\u041a\u0430\u0440\u0442\u0438\u043d\u043a\u0430',
            controlsBackgroundLayers: '\u041f\u043e\u0432\u0435\u0440\u0445 \u0444\u043e\u043d\u0430',
            controlsPages: '\u0421\u0442\u0440\u0430\u043d\u0438\u0446\u044b',
            controlsStatusBar: '\u0421\u0442\u0430\u0442\u0443\u0441-\u0431\u0430\u0440',
            controlsStatusField: '\u041f\u0430\u043d\u0435\u043b\u044c',
            controlsStatusVisibility: '\u0412\u0438\u0434\u0438\u043c\u043e\u0441\u0442\u044c',
            controlsStatusPosition: '\u0420\u0430\u0441\u043f\u043e\u043b\u043e\u0436\u0435\u043d\u0438\u0435',
            controlsStatusContent: '\u0427\u0442\u043e \u043f\u043e\u043a\u0430\u0437\u044b\u0432\u0430\u0442\u044c',
            controlsClock: '\u0427\u0430\u0441\u044b',
            controlsProgressBar: '\u0428\u043a\u0430\u043b\u0430',
            controlsProgressPosition: '\u0413\u0434\u0435 \u0448\u043a\u0430\u043b\u0430',
            controlsRemaining: '\u041e\u0441\u0442\u0430\u0442\u043e\u043a',
            noteReturn: '\u041d\u0430\u0437\u0430\u0434 \u043a \u0442\u0435\u043a\u0441\u0442\u0443',
            directionVertical: '\u0412\u0435\u0440\u0442\u0438\u043a\u0430\u043b\u044c\u043d\u043e',
            directionHorizontal: '\u0413\u043e\u0440\u0438\u0437\u043e\u043d\u0442\u0430\u043b\u044c\u043d\u043e',
            animationNone: '\u0411\u0435\u0437 \u0430\u043d\u0438\u043c\u0430\u0446\u0438\u0438',
            animationSoft: '\u041c\u044f\u0433\u043a\u043e',
            animationSlide: '\u0421\u043b\u0430\u0439\u0434',
            speedFast: '\u0411\u044b\u0441\u0442\u0440\u043e',
            speedNormal: '\u041d\u043e\u0440\u043c\u0430\u043b\u044c\u043d\u043e',
            speedSlow: '\u041c\u0435\u0434\u043b\u0435\u043d\u043d\u043e',
            statusBarOn: '\u041f\u043e\u043a\u0430\u0437\u0430\u0442\u044c \u0441\u0442\u0430\u0442\u0443\u0441',
            statusBarOff: '\u0421\u043a\u0440\u044b\u0442\u044c \u0441\u0442\u0430\u0442\u0443\u0441',
            statusClockOn: '\u0427\u0430\u0441\u044b',
            statusClockOff: '\u0411\u0435\u0437 \u0447\u0430\u0441\u043e\u0432',
            statusProgressOn: '\u0428\u043a\u0430\u043b\u0430 \u043f\u0440\u043e\u0433\u0440\u0435\u0441\u0441\u0430',
            statusProgressOff: '\u0411\u0435\u0437 \u0448\u043a\u0430\u043b\u044b',
            statusProgressBottom: '\u0428\u043a\u0430\u043b\u0430 \u0441\u043d\u0438\u0437\u0443',
            statusProgressSide: '\u0428\u043a\u0430\u043b\u0430 \u0441\u043f\u0440\u0430\u0432\u0430',
            statusRemainingOn: '\u041e\u0441\u0442\u0430\u043b\u043e\u0441\u044c \u0441\u0442\u0440\u0430\u043d\u0438\u0446',
            statusRemainingOff: '\u0411\u0435\u0437 \u043e\u0441\u0442\u0430\u0442\u043a\u0430',
            statusAlignCenter: '\u041f\u043e \u0446\u0435\u043d\u0442\u0440\u0443',
            statusAlignEdge: '\u0423 \u043a\u0440\u0430\u044f',
            statusSize: '\u0420\u0430\u0437\u043c\u0435\u0440',
            backgroundUpload: '\u0417\u0430\u0433\u0440\u0443\u0437\u0438\u0442\u044c \u0444\u043e\u043d',
            backgroundClear: '\u0423\u0431\u0440\u0430\u0442\u044c \u0444\u043e\u043d',
            backgroundPagesSolid: '\u0421\u0442\u0440\u0430\u043d\u0438\u0446\u044b',
            backgroundPagesTransparent: '\u0422\u0435\u043a\u0441\u0442 \u043d\u0430 \u0444\u043e\u043d\u0435',
            backgroundStatusSolid: '\u0421\u0442\u0430\u0442\u0443\u0441',
            backgroundStatusTransparent: '\u0421\u0442\u0430\u0442\u0443\u0441 \u043d\u0430 \u0444\u043e\u043d\u0435',
            resetReaderAppearance: '\u0421\u0431\u0440\u043e\u0441\u0438\u0442\u044c \u043e\u0444\u043e\u0440\u043c\u043b\u0435\u043d\u0438\u0435',
            resetReaderAppearanceHint: '\u041f\u0440\u043e\u0433\u0440\u0435\u0441\u0441 \u0438 \u0437\u0430\u043a\u043b\u0430\u0434\u043a\u0438 \u043e\u0441\u0442\u0430\u043d\u0443\u0442\u0441\u044f.',
            resetReaderAppearanceConfirm: '\u0412\u0435\u0440\u043d\u0443\u0442\u044c \u0441\u0442\u0430\u043d\u0434\u0430\u0440\u0442\u043d\u043e\u0435 \u043e\u0444\u043e\u0440\u043c\u043b\u0435\u043d\u0438\u0435 \u0447\u0438\u0442\u0430\u043b\u043a\u0438? \u041f\u0440\u043e\u0433\u0440\u0435\u0441\u0441 \u0438 \u0437\u0430\u043a\u043b\u0430\u0434\u043a\u0438 \u043d\u0435 \u0438\u0437\u043c\u0435\u043d\u044f\u0442\u0441\u044f.',
            resetReaderAppearanceSuccess: '\u041e\u0444\u043e\u0440\u043c\u043b\u0435\u043d\u0438\u0435 \u0447\u0438\u0442\u0430\u043b\u043a\u0438 \u0441\u0431\u0440\u043e\u0448\u0435\u043d\u043e.',
            backgroundTooLarge: '\u041a\u0430\u0440\u0442\u0438\u043d\u043a\u0430 \u0444\u043e\u043d\u0430 \u0434\u043e\u043b\u0436\u043d\u0430 \u0431\u044b\u0442\u044c \u0434\u043e 4 \u041c\u0411.',
            backgroundInvalid: 'Выберите изображение PNG, JPEG, GIF или WebP.',
            einkContrast: '\u041a\u043e\u043d\u0442\u0440\u0430\u0441\u0442',
            einkPaper: '\u0411\u0443\u043c\u0430\u0433\u0430',
            einkInk: '\u0427\u0435\u0440\u043d\u0438\u043b\u0430',
            loadingBook: '\u041f\u043e\u0434\u0433\u043e\u0442\u043e\u0432\u043a\u0430 \u043a\u043d\u0438\u0433\u0438...',
            loadingFetch: '\u0417\u0430\u0433\u0440\u0443\u0437\u043a\u0430 \u043a\u043d\u0438\u0433\u0438...',
            loadingParse: '\u041f\u043e\u0434\u0433\u043e\u0442\u043e\u0432\u043a\u0430 \u0442\u0435\u043a\u0441\u0442\u0430...',
            loadingPages: '\u0420\u0430\u0437\u0431\u0438\u0432\u043a\u0430 \u043d\u0430 \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u044b...',
            loadingPagesCompact: '\u0421\u0447\u0438\u0442\u0430\u044e \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u044b...',
            loadingPagesFinalizing: '\u0413\u043e\u0442\u043e\u0432\u043b\u044e \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u0443...',
            loadingPagedPage: '\u0413\u043e\u0442\u043e\u0432\u043b\u044e \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u0443',
            restoringPage: '\u0412\u043e\u0441\u0441\u0442\u0430\u043d\u0430\u0432\u043b\u0438\u0432\u0430\u044e \u043c\u0435\u0441\u0442\u043e \u0447\u0442\u0435\u043d\u0438\u044f...',
            refreshingPagesCompact: '\u041f\u0435\u0440\u0435\u0441\u0442\u0440\u0430\u0438\u0432\u0430\u044e \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u044b...',
            contents: '\u0421\u043e\u0434\u0435\u0440\u0436\u0430\u043d\u0438\u0435',
            annotation: '\u0410\u043d\u043d\u043e\u0442\u0430\u0446\u0438\u044f',
            bookNotes: '\u041f\u0440\u0438\u043c\u0435\u0447\u0430\u043d\u0438\u044f',
            backToContents: '\u041d\u0430\u0437\u0430\u0434 \u043a \u0441\u043e\u0434\u0435\u0440\u0436\u0430\u043d\u0438\u044e',
            show: '\u041f\u043e\u043a\u0430\u0437\u0430\u0442\u044c',
            hide: '\u0421\u043a\u0440\u044b\u0442\u044c',
            settings: '\u041d\u0430\u0441\u0442\u0440\u043e\u0439\u043a\u0438',
            screen: '\u042d\u043a\u0440\u0430\u043d',
            rebuildPages: '\u041f\u0435\u0440\u0435\u0441\u0442\u0440\u043e\u0438\u0442\u044c \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u0443',
            refreshingLayout: '\u041e\u0431\u043d\u043e\u0432\u043b\u0435\u043d\u0438\u0435 \u0432\u0438\u0434\u0430...',
        };
    }

    get readerHelpIntro() {
        return (this.isCompactLayout ? this.uiText.helpMobileIntro : this.uiText.helpDesktopIntro);
    }

    get readerHelpItems() {
        if (this.isPagedMode) {
            if (this.isCompactLayout) {
                return [
                    '\u041a\u0430\u0441\u0430\u043d\u0438\u0435 \u0441\u043b\u0435\u0432\u0430/\u0441\u043f\u0440\u0430\u0432\u0430 \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u044b \u043b\u0438\u0441\u0442\u0430\u0435\u0442 \u043a\u043d\u0438\u0433\u0443.',
                    '\u0421\u0432\u0430\u0439\u043f \u0432\u0432\u0435\u0440\u0445/\u0432\u043d\u0438\u0437 \u0438\u043b\u0438 \u0432\u043b\u0435\u0432\u043e/\u0432\u043f\u0440\u0430\u0432\u043e \u0442\u043e\u0436\u0435 \u043f\u0435\u0440\u0435\u043b\u0438\u0441\u0442\u044b\u0432\u0430\u0435\u0442.',
                    '\u041a\u0430\u0441\u0430\u043d\u0438\u0435 \u043f\u043e \u0446\u0435\u043d\u0442\u0440\u0443 \u043f\u043e\u043a\u0430\u0437\u044b\u0432\u0430\u0435\u0442 \u0438\u043b\u0438 \u0441\u043a\u0440\u044b\u0432\u0430\u0435\u0442 \u043f\u0430\u043d\u0435\u043b\u0438.',
                    '\u041a\u043d\u043e\u043f\u043a\u0430 \u00ab?\u00bb \u0432\u0441\u0435\u0433\u0434\u0430 \u043e\u0442\u043a\u0440\u044b\u0432\u0430\u0435\u0442 \u044d\u0442\u0443 \u043f\u043e\u0434\u0441\u043a\u0430\u0437\u043a\u0443.',
                ];
            }

            return [
                '\u041a\u043b\u0438\u043a \u043f\u043e \u0432\u0435\u0440\u0445\u043d\u0435\u0439/\u043d\u0438\u0436\u043d\u0435\u0439 \u0437\u043e\u043d\u0435 \u0438\u043b\u0438 \u043f\u043e \u043b\u0435\u0432\u043e\u0439/\u043f\u0440\u0430\u0432\u043e\u0439 \u0437\u043e\u043d\u0435 \u043b\u0438\u0441\u0442\u0430\u0435\u0442 \u0441\u0442\u0440\u0430\u043d\u0438\u0446\u044b.',
                '\u041a\u043e\u043b\u0435\u0441\u043e \u043c\u044b\u0448\u0438 \u0442\u043e\u0436\u0435 \u043b\u0438\u0441\u0442\u0430\u0435\u0442 \u043a\u043d\u0438\u0433\u0443.',
                '\u041a\u043b\u0430\u0432\u0438\u0448\u0438 `\u2190 \u2192 \u2191 \u2193`, `PageUp`, `PageDown` \u0438 `Space` \u0440\u0430\u0431\u043e\u0442\u0430\u044e\u0442 \u0434\u043b\u044f \u043d\u0430\u0432\u0438\u0433\u0430\u0446\u0438\u0438.',
                '\u041a\u043b\u0438\u043a \u043f\u043e \u0446\u0435\u043d\u0442\u0440\u0443 \u043f\u043e\u043a\u0430\u0437\u044b\u0432\u0430\u0435\u0442 \u0438\u043b\u0438 \u0441\u043a\u0440\u044b\u0432\u0430\u0435\u0442 \u043f\u0430\u043d\u0435\u043b\u0438.',
            ];
        }

        if (this.isCompactLayout) {
            return [
                '\u041b\u0438\u0441\u0442\u0430\u0439\u0442\u0435 \u043a\u043d\u0438\u0433\u0443 \u043e\u0431\u044b\u0447\u043d\u044b\u043c \u0441\u043a\u0440\u043e\u043b\u043b\u043e\u043c \u0438\u043b\u0438 \u0441\u0432\u0430\u0439\u043f\u043e\u043c.',
                '\u041d\u0438\u0436\u043d\u044f\u044f \u043f\u0430\u043d\u0435\u043b\u044c \u0434\u0430\u0451\u0442 \u0431\u044b\u0441\u0442\u0440\u044b\u0439 \u0434\u043e\u0441\u0442\u0443\u043f \u043a \u043c\u0435\u0441\u0442\u0430\u043c, \u043e\u0433\u043b\u0430\u0432\u043b\u0435\u043d\u0438\u044e \u0438 \u043d\u0430\u0441\u0442\u0440\u043e\u0439\u043a\u0430\u043c.',
                '\u041a\u043d\u043e\u043f\u043a\u0430 \u00ab?\u00bb \u0432 \u043b\u044e\u0431\u043e\u0439 \u043c\u043e\u043c\u0435\u043d\u0442 \u043e\u0442\u043a\u0440\u043e\u0435\u0442 \u044d\u0442\u0443 \u043f\u0430\u043c\u044f\u0442\u043a\u0443.',
            ];
        }

        return [
            '\u0412 \u0440\u0435\u0436\u0438\u043c\u0435 \u00ab\u043b\u0435\u043d\u0442\u0430\u00bb \u043a\u043d\u0438\u0433\u0430 \u0447\u0438\u0442\u0430\u0435\u0442\u0441\u044f \u043e\u0431\u044b\u0447\u043d\u044b\u043c \u0441\u043a\u0440\u043e\u043b\u043b\u043e\u043c.',
            '\u0418\u0441\u043f\u043e\u043b\u044c\u0437\u0443\u0439\u0442\u0435 \u043c\u044b\u0448\u044c, \u0442\u0430\u0447\u043f\u0430\u0434 \u0438\u043b\u0438 \u043a\u043b\u0430\u0432\u0438\u0448\u0438 `PageUp`/`PageDown`, `Space`, `Home`, `End`.',
            '\u041e\u0433\u043b\u0430\u0432\u043b\u0435\u043d\u0438\u0435 \u0438 \u00ab\u041c\u043e\u0438 \u043c\u0435\u0441\u0442\u0430\u00bb \u043f\u043e\u043c\u043e\u0433\u0430\u044e\u0442 \u0431\u044b\u0441\u0442\u0440\u043e \u0432\u0435\u0440\u043d\u0443\u0442\u044c\u0441\u044f \u043a \u043d\u0443\u0436\u043d\u043e\u043c\u0443 \u0444\u0440\u0430\u0433\u043c\u0435\u043d\u0442\u0443.',
        ];
    }

    get compactProgressHint() {
        return (this.showDisplayPagedPageCounter)
            ? `${this.displayProgressPercent}% | ${this.displayCurrentPage}/${this.displayTotalPages}`
            : `${this.displayProgressPercent}%`;
    }

    get compactStatusBarText() {
        const base = (this.showDisplayPagedPageCounter)
            ? `${this.readerProgressLabel} | ${this.displayCurrentPage}/${this.displayTotalPages}`
            : this.readerProgressLabel;
        if (!this.activePreferences.statusBarRemaining || !this.statusRemainingText)
            return base;

        return `${base} · ${this.statusRemainingText}`;
    }

    get desktopStatusBarText() {
        const parts = [this.compactStatusBarText];
        if (this.readerSectionMeta)
            parts.push(this.readerSectionMeta);

        return parts.join(' · ');
    }

    get statusRemainingText() {
        const total = Math.max(1, Number(this.displayTotalPages || this.totalPages || 1) || 1);
        const current = Math.max(1, Math.min(total, Number(this.displayCurrentPage || this.currentPage || 1) || 1));
        const remaining = Math.max(0, total - current);
        return `${remaining} \u0441\u0442\u0440.`;
    }

    get statusBarProgressPercent() {
        return Math.max(0, Math.min(100, Number(this.displayProgressPercent || 0) || 0));
    }

    get statusBarSize() {
        return Math.max(10, Math.min(18, Math.round(Number(this.activePreferences.statusBarSize || 12) || 12)));
    }

    get statusBarStyle() {
        const size = this.statusBarSize;
        return {
            '--reader-status-font-size': `${size}px`,
            '--reader-status-padding-y': `${Math.max(3, Math.round(size * 0.38))}px`,
            '--reader-status-padding-x': `${Math.max(9, Math.round(size * 1.16))}px`,
            '--reader-status-progress-height': `${Math.max(3, Math.round(size * 0.32))}px`,
        };
    }

    get statusBarClass() {
        return {
            'reader-status-bar--progress-side': this.activePreferences.statusBarProgressPosition === 'side',
        };
    }

    get compactStatusBarBuildText() {
        const sourceMessage = String(this.loadingMessage || '').trim();
        const isActivePagedBuild = !!(this.bookPreparing || this.isPagedBuildPending);
        const hasMeasuredProgress = isActivePagedBuild && this.pagedBuildProgressPercent > 0;
        let pagesMessage = '';

        if (isActivePagedBuild && sourceMessage)
            pagesMessage = sourceMessage;
        else if (hasMeasuredProgress)
            pagesMessage = `${this.uiText.loadingPagesCompact.replace('...', '')} ${this.pagedBuildProgressPercent}%`;
        else if (this.isCompactChromeBuildPending || this.compactChromeStatusHold)
            pagesMessage = this.uiText.refreshingPagesCompact;
        else
            pagesMessage = this.uiText.loadingPagesCompact;

        return `${this.readerProgressLabel} · ${pagesMessage}`;
    }

    get isPagedBuildPending() {
        return !!(this.isPagedMode && (this.bookPreparing || this.pagedBuildInProgress));
    }

    get showCompactPagedBuildIndicator() {
        return !!(
            this.isCompactLayout
            && (this.isPagedBuildPending || this.isCompactChromeBuildPending || this.compactChromeStatusHold)
        );
    }

    get showDesktopPagedBuildIndicator() {
        return !!(
            !this.isCompactLayout
            && this.showDesktopStatusBar
            && this.isPagedBuildPending
            && (!this.activePagedPage || this.pagesStreaming)
        );
    }

    get showPagedPreparingSheet() {
        if (this.isPagedLayoutWaiting)
            return true;

        return !!(
            this.isPagedMode
            && !this.activePagedPage
            && this.readerHtml
            && (
                !this.pagedPages.length
                || this.bookPreparing
                || this.pagedBuildInProgress
                || this.pagedViewportBuildQueued
                || this.restorePending
                || this.loadingMessage
            )
        );
    }

    get pagedPreparingText() {
        const sourceMessage = String(this.loadingMessage || '').trim();
        if (sourceMessage)
            return sourceMessage;

        if (this.pagedBuildProgressPercent > 0)
            return `${this.uiText.loadingPagesCompact.replace('...', '')} ${this.pagedBuildProgressPercent}%`;

        if (this.restorePending)
            return this.uiText.restoringPage;

        return this.uiText.loadingPagesCompact;
    }

    get isCompactChromeBuildPending() {
        return !!(
            this.layoutRefreshReason === 'compact-chrome'
            || this.compactChromePagedBuildPending
            || this.compactChromeAwaitingCalibration
        );
    }

    get showPagedPageCounter() {
        return !!(this.isPagedMode && !this.isPagedBuildPending && this.totalPages > 1);
    }

    get showDisplayPagedPageCounter() {
        if (this.shouldUseStableReaderStatus)
            return !!this.stableReaderStatus.pageMeta;

        return this.showPagedPageCounter;
    }

    get displayCurrentPage() {
        return this.shouldUseStableReaderStatus ? this.stableReaderStatus.currentPage : this.currentPage;
    }

    get displayTotalPages() {
        return this.shouldUseStableReaderStatus ? this.stableReaderStatus.totalPages : this.totalPages;
    }

    get showLayoutRefreshIndicator() {
        return !!(
            this.layoutRefreshing
            && !this.bookPreparing
            && !(this.isCompactLayout && this.layoutRefreshReason === 'compact-chrome')
            && (!this.pagedBuildInProgress || this.layoutRefreshReason === 'compact-chrome')
        );
    }

    get isCompactChromeLayoutRefresh() {
        return this.layoutRefreshReason === 'compact-chrome';
    }

    get activePagedPage() {
        if (!this.isPagedMode || !this.pagedPages.length)
            return null;

        return this.pagedPages[Math.max(0, Math.min(this.pagedPages.length - 1, this.currentPageIndex))] || null;
    }

    get isPagedLayoutWaiting() {
        if (!this.activePagedPage)
            return false;
        if (this.pagedOrientationTimer !== null)
            return true;
        if (!this.committedPagedContentSize)
            return false;

        const {width, height} = this.pagedContentSize;
        return width < this.committedPagedContentSize.width || height < this.committedPagedContentSize.height;
    }

    get isDualPagedSpread() {
        const pageLeafWidth = Math.floor((this.pageFrameWidth - this.dualPageGap) / 2);
        return !!(
            this.isPagedMode
            && !this.isCompactLayout
            && this.activePreferences.pagedSpreadMode === 'dual'
            && this.availableReaderFrameWidth >= 760
            && pageLeafWidth >= 280
        );
    }

    get dualPageGap() {
        if (this.isCompactLayout)
            return 0;

        const value = Number(this.activePreferences.dualPageGap);
        return Math.max(0, Math.min(240, Math.round(Number.isFinite(value) ? value : 28)));
    }

    get pageVerticalPadding() {
        const fallback = (this.isCompactLayout ? 6 : 18);
        return this.normalizePageSpacingValue(this.activePreferences.pageVerticalPadding, fallback, 160);
    }

    get pageHorizontalPadding() {
        const fallback = (this.isCompactLayout ? 5 : 18);
        return this.normalizePageSpacingValue(this.activePreferences.pageHorizontalPadding, fallback, 200);
    }

    get pageOuterGap() {
        const fallback = (this.isCompactLayout ? 10 : 28);
        return this.normalizePageSpacingValue(this.activePreferences.pageOuterGap, fallback, 160);
    }

    get pagePaddingTop() {
        return this.normalizePageSpacingValue(this.activePreferences.pagePaddingTop, this.pageVerticalPadding, 160);
    }

    get pagePaddingBottom() {
        const fallback = this.isCompactLayout ? Math.max(0, this.pageVerticalPadding + 2) : Math.max(0, this.pageVerticalPadding + 4);
        return this.normalizePageSpacingValue(this.activePreferences.pagePaddingBottom, fallback, 160);
    }

    get pagePaddingLeft() {
        return this.normalizePageSpacingValue(this.activePreferences.pagePaddingLeft, this.pageHorizontalPadding, 200);
    }

    get pagePaddingRight() {
        return this.normalizePageSpacingValue(this.activePreferences.pagePaddingRight, this.pageHorizontalPadding, 200);
    }

    get pagePaddingPreviewClass() {
        const edge = String(this.pagePaddingPreviewEdge || '').trim();
        return edge ? `reader-page-sheet--padding-preview-${edge}` : '';
    }

    get pageOuterGapTop() {
        return this.normalizePageSpacingValue(this.activePreferences.pageOuterGapTop, this.pageOuterGap, 160);
    }

    get pageOuterGapBottom() {
        return this.normalizePageSpacingValue(this.activePreferences.pageOuterGapBottom, this.pageOuterGap, 160);
    }

    get pageOuterGapLeft() {
        const fallback = this.isCompactLayout ? 6 : 18;
        return this.normalizePageSpacingValue(this.activePreferences.pageOuterGapLeft, fallback, 160);
    }

    get pageOuterGapRight() {
        const fallback = this.isCompactLayout ? 6 : 18;
        return this.normalizePageSpacingValue(this.activePreferences.pageOuterGapRight, fallback, 160);
    }

    get configuredReaderShellHorizontalPadding() {
        return Math.max(0, this.pageOuterGapLeft + this.pageOuterGapRight);
    }

    normalizePageSpacingValue(value, fallback = 0, max = 160) {
        return readerProgressUtils.normalizePageSpacingValue(value, fallback, max);
    }

    get activePagedSpread() {
        if (!this.isDualPagedSpread)
            return [];

        const firstIndex = Math.max(0, Math.min(this.pagedPages.length - 1, this.currentPageIndex));
        const pages = [0, 1].map((offset) => {
            const index = firstIndex + offset;
            const page = this.pagedPages[index] || null;
            return {
                index,
                empty: !page,
                html: page ? this.renderPagedPageHtml(page, index) : '',
                sectionId: page ? page.sectionId || '' : '',
            };
        });

        return pages;
    }

    get currentDynamicBottomClipCompensation() {
        return (this.isCompactLayout
            ? (Number(this.dynamicBottomClipCompensationCompact || 0) || 0)
            : (Number(this.dynamicBottomClipCompensationRegular || 0) || 0));
    }

    setCurrentDynamicBottomClipCompensation(value = 0) {
        const safeValue = Math.max(0, Math.round(Number(value || 0) || 0));
        if (this.isCompactLayout)
            this.dynamicBottomClipCompensationCompact = safeValue;
        else
            this.dynamicBottomClipCompensationRegular = safeValue;
        return safeValue;
    }

    getBottomClipCompensationGeometryKey() {
        if (!this.isPagedMode)
            return '';

        const viewportWidth = Math.round(Number(this.scrollerViewportWidth || 0) || 0);
        const viewportHeight = Math.round(Number(this.scrollerViewportHeight || 0) || 0);
        if (!viewportWidth || !viewportHeight)
            return '';

        return [
            (this.isCompactLayout ? 'compact' : 'regular'),
            Math.round(Number(this.pageFrameWidth || 0) || 0),
            Math.round(Number(this.pageMeasureFrameWidth || 0) || 0),
            Math.round(Number(this.pageMinHeight || 0) || 0),
            this.layoutSignatureForPreferences(this.activePreferences),
            this.readerSourceKey,
        ].join('|');
    }

    rememberBottomClipCompensation(key = '', value = 0) {
        const safeKey = String(key || '');
        if (!safeKey)
            return;

        const safeValue = Math.max(0, Math.round(Number(value || 0) || 0));
        if (this.bottomClipCompensationByGeometry.has(safeKey))
            this.bottomClipCompensationByGeometry.delete(safeKey);
        this.bottomClipCompensationByGeometry.set(safeKey, safeValue);
        while (this.bottomClipCompensationByGeometry.size > 8) {
            const oldestKey = this.bottomClipCompensationByGeometry.keys().next().value;
            this.bottomClipCompensationByGeometry.delete(oldestKey);
            this.bottomClipCalibrationAttemptsByGeometry.delete(oldestKey);
        }
    }

    resetBottomClipCalibrationSample() {
        this.bottomClipCalibrationSampleKey = '';
        this.bottomClipCalibrationSampleCount = 0;
        this.bottomClipCalibrationSampleOverflow = 0;
        this.bottomClipCalibrationSampleGeneration = 0;
    }

    syncBottomClipCompensationGeometry() {
        const nextKey = this.getBottomClipCompensationGeometryKey();
        if (!nextKey || nextKey === this.bottomClipCompensationGeometryKey)
            return false;

        const previousKey = this.bottomClipCompensationGeometryKey;
        if (this.bottomClipCompensationPendingKey)
            this.bottomClipCalibrationAttemptsByGeometry.delete(this.bottomClipCompensationPendingKey);
        else if (previousKey)
            this.bottomClipCalibrationAttemptsByGeometry.delete(previousKey);
        this.bottomClipCalibrationAttemptsByGeometry.delete(nextKey);
        this.bottomClipCompensationGeometryKey = nextKey;
        this.bottomClipCompensationPendingKey = '';
        this.bottomClipGeometryChangedAt = Date.now();
        this.resetBottomClipCalibrationSample();
        const storedValue = this.bottomClipCompensationByGeometry.has(nextKey)
            ? this.bottomClipCompensationByGeometry.get(nextKey)
            : 0;
        this.setCurrentDynamicBottomClipCompensation(storedValue);
        return true;
    }

    get activePagedPageRenderedHtml() {
        const page = this.activePagedPage;
        if (!page)
            return '';

        return this.renderPagedPageHtml(page, this.currentPageIndex);
    }

    getPagedHighlightState() {
        const pages = this.pagedPages || [];
        const html = this.readerHtml || '';
        let cache = this._pagedHighlightBaseOffsetsCache;
        // The layout builder only appends to this array. Reflow replaces it.
        if (!cache || cache.pages !== pages || cache.html !== html || cache.offsets.length > pages.length) {
            const lineBreaks = new Set();
            const docText = cache?.html === html ? cache.docText : extractHighlightPlainText(html, lineBreaks);
            cache = {pages, html, offsets: [], docText, lineBreaks: cache?.html === html ? cache.lineBreaks : lineBreaks};
            this._pagedHighlightBaseOffsetsCache = cache;
        }
        if (cache.offsets.length < pages.length) {
            const added = pages.slice(cache.offsets.length).map(page => extractHighlightPlainText(page?.html || ''));
            computePagedHighlightBaseOffsets(cache.docText, added, cache);
        }
        return cache;
    }

    getPagedHighlightBaseOffsets() {
        return this.getPagedHighlightState().offsets;
    }

    getPagedHighlightBaseOffset(pageIndex = 0) {
        const offsets = this.getPagedHighlightBaseOffsets();
        return Number(offsets[pageIndex]) || 0;
    }

    get readerRenderedHtml() {
        return applyHighlightsToHtml(this.hydrateReaderImages(this.readerHtml), this.bookmarks, {
            paged: false,
            baseOffset: 0,
        });
    }

    renderPagedPageHtml(page = null, pageIndex = 0) {
        if (!page)
            return '';

        let html = page.html || '';
        if (this.bookmarks.some(isReaderHighlight)) {
            const highlightState = this.getPagedHighlightState();
            html = applyHighlightsToHtml(html, this.bookmarks, {
                paged: true,
                baseOffset: Number(highlightState.offsets[pageIndex]) || 0,
                sectionId: String(page.sectionId || '').trim(),
                documentText: highlightState.docText || '',
                documentLineBreaks: highlightState.lineBreaks,
            });
        }
        const activeResult = this.searchResults[this.currentSearchResultIndex];
        if (this.searchQuery.trim() && activeResult?.pageIndex === pageIndex)
            html = this.highlightHtmlMatches(html, this.searchQuery);

        return this.hydrateReaderImages(this.wrapPagedFootnotes(html, page.footnotesHtml));
    }

    renderReflowPageStartOverride(page = null, pageIndex = 0) {
        const override = this.reflowPageStartOverride;
        if (!override || !page || this.searchQuery.trim())
            return '';
        if (Number(override.pageIndex) !== Number(pageIndex) && !this.pageHtmlContainsReaderSnippet(page.html || '', override.textSnippet || ''))
            return '';

        const html = this.trimPagedPageHtmlBeforeSnippet(page.html || '', override.textSnippet || '');
        return html || '';
    }

    pageHtmlContainsReaderSnippet(html = '', textSnippet = '') {
        return readerTextUtils.pageHtmlContainsReaderSnippet(
            html,
            textSnippet,
            (value) => this.getHtmlReaderSearchText(value),
        );
    }

    get hasSearchResults() {
        return this.searchResults.length > 0;
    }

    get searchResultsLabel() {
        if (!this.hasSearchResults)
            return '';
        return `${this.currentSearchResultIndex + 1}/${this.searchResults.length} | ${this.uiText.readModePages} ${this.searchResults[this.currentSearchResultIndex].pageIndex + 1}`;
    }

    get pagedTransitionName() {
        if (this.isHorizontalPaged)
            return (this.pageTurnDirection < 0 ? 'reader-page-slide-x-back' : 'reader-page-slide-x-forward');

        return (this.pageTurnDirection < 0 ? 'reader-page-slide-y-back' : 'reader-page-slide-y-forward');
    }

    get readerPageMeta() {
        if (this.shouldUseStableReaderStatus)
            return this.stableReaderStatus.pageMeta || '';

        return (this.showPagedPageCounter)
            ? `${this.currentPage}/${this.totalPages}`
            : '';
    }

    get readerSectionMeta() {
        if (this.shouldUseStableReaderStatus)
            return this.stableReaderStatus.sectionMeta || '';

        return (this.isCompactLayout ? '' : this.currentSectionTitle);
    }

    get showCompactStatusBar() {
        return !!(this.isCompactLayout && this.activePreferences.showStatusBar);
    }

    get showCompactPagedBuildOverlay() {
        return !!(
            this.showCompactPagedBuildIndicator
            && !this.showCompactStatusBar
            && !this.controlsOpen
        );
    }

    get showDesktopStatusBar() {
        return !this.isCompactLayout && !!this.activePreferences.showStatusBar;
    }

    get isPagedMode() {
        return this.activePreferences.readMode === 'paged';
    }

    get showPageFootnotes() {
        return this.preferences.showPageFootnotes !== false;
    }

    get isHorizontalPaged() {
        return this.isPagedMode && this.activePreferences.pagedDirection === 'horizontal';
    }

    get isVerticalPaged() {
        return this.isPagedMode && !this.isHorizontalPaged;
    }

    get pagedStep() {
        return this.isDualPagedSpread ? 2 : 1;
    }

    get pagedMetrics() {
        const pageOffsets = this.pageOffsets;
        const totalPages = Math.max(1, Math.ceil((this.pagedPages.length || pageOffsets.length) / this.pagedStep));
        const pageSize = 1;
        const maxScroll = Math.max(0, totalPages - 1);

        return {pageSize, maxScroll, totalPages, pageOffsets};
    }

    get pageOffsets() {
        if (!this.isPagedMode)
            return [0];

        const step = this.pagedStep;
        return (this.pagedPages.length
            ? this.pagedPages.filter((_, index) => index % step === 0).map((_, index) => index * step)
            : [0]);
    }

    get currentPagedPageIndex() {
        if (!this.isPagedMode)
            return 0;

        return Math.max(0, Math.min(this.totalPagedLogicalPages - 1, this.currentPageIndex));
    }

    get totalPages() {
        const scroller = this.$refs ? this.$refs.scroller : null;
        if (this.isPagedMode)
            return Math.max(1, Math.ceil(this.pagedPages.length / this.pagedStep));

        if (!scroller || !(this.scrollerViewportHeight || scroller.clientHeight))
            return 1;

        return Math.max(1, Math.ceil(scroller.scrollHeight / scroller.clientHeight));
    }

    get totalPagedLogicalPages() {
        return Math.max(1, this.pagedPages.length);
    }

    get currentPage() {
        if (this.isPagedMode)
            return Math.min(this.totalPages, Math.max(1, Math.floor(this.currentPagedPageIndex / this.pagedStep) + 1));

        const scroller = this.$refs ? this.$refs.scroller : null;
        if (!scroller || !(this.scrollerViewportHeight || scroller.clientHeight))
            return 1;

        return Math.min(this.totalPages, Math.max(1, Math.floor(scroller.scrollTop / scroller.clientHeight) + 1));
    }

    get pageAnimationDurationMs() {
        const speed = String(this.activePreferences.pageAnimationSpeed || 'normal');
        if (speed === 'fast')
            return 90;
        if (speed === 'slow')
            return 320;
        return 180;
    }

    get pageAnimationShiftPx() {
        const animation = String(this.activePreferences.pageAnimation || 'soft');
        if (animation === 'none')
            return 0;
        if (animation === 'slide')
            return 34;
        return 0;
    }

    get pageAnimationOpacityStart() {
        const animation = String(this.activePreferences.pageAnimation || 'soft');
        if (animation === 'none')
            return 1;
        if (animation === 'slide')
            return 0;
        return 0.15;
    }

    get pageAnimationScaleStart() {
        const animation = String(this.activePreferences.pageAnimation || 'soft');
        if (animation === 'none')
            return 1;
        if (animation === 'slide')
            return 1;
        return 0.992;
    }

    get readerShellVerticalPadding() {
        const shell = (this.$refs ? this.$refs.readerShell : null);
        if (!shell || typeof window === 'undefined' || !window.getComputedStyle)
            return 0;

        const style = window.getComputedStyle(shell);
        const padTop = parseFloat(style.paddingTop || '0') || 0;
        const padBottom = parseFloat(style.paddingBottom || '0') || 0;
        return padTop + padBottom;
    }

    measureCompactVisibleScrollerHeight(scroller) {
        if (!this.isCompactLayout || !scroller || typeof window === 'undefined' || !window.visualViewport)
            return 0;

        const rect = scroller.getBoundingClientRect();
        const viewportHeight = Number(window.visualViewport.height || 0) || 0;
        if (!viewportHeight)
            return 0;

        return Math.max(0, Math.floor(Math.min(
            rect.height || 0,
            viewportHeight - Math.max(0, rect.top || 0),
        )));
    }

    get readerMobileFooterHeight() {
        if (!this.isCompactLayout)
            return 0;

        const footer = (this.$refs ? this.$refs.readerMobileFooter : null);
        if (!footer)
            return 0;

        const rect = (typeof footer.getBoundingClientRect === 'function')
            ? footer.getBoundingClientRect()
            : null;

        return Math.max(0, Math.round((rect && rect.height) || footer.offsetHeight || 0));
    }

    get readerBodyStyle() {
        const scrollerHeight = (this.scrollerViewportHeight || ((this.$refs && this.$refs.scroller && this.$refs.scroller.clientHeight) || 0));
        const pagePaddingX = Math.max(0, this.pagePaddingLeft + this.pagePaddingRight);
        const fallbackHeight = Math.max((this.isCompactLayout ? 120 : 180), scrollerHeight - (this.isCompactLayout ? 16 : 44));
        const pageHeight = Math.max((this.isCompactLayout ? 120 : 180), this.pageMinHeight || fallbackHeight);
        const pageColumnWidth = Math.max(180, this.pageMeasureFrameWidth - pagePaddingX - 2);
        const imageMargins = 2 * Math.max(18, this.activePreferences.fontSize * 1.1);
        // Reserve both page borders and the same 12px inset used when checking page overflow.
        const mediaHeight = Math.min(
            pageHeight - (this.isCompactLayout ? 48 : 84),
            pageHeight - this.pagePaddingTop - this.pagePaddingBottom - imageMargins - 14,
        );
        const paragraphSpacing = Number.isFinite(Number(this.activePreferences.paragraphSpacing))
            ? Number(this.activePreferences.paragraphSpacing)
            : 0.8;
        const pagedParagraphSpacing = Math.abs(paragraphSpacing - 0.8) < 0.001
            ? 0.42
            : Math.max(0, Math.round(paragraphSpacing * 0.65 * 100) / 100);
        const letterSpacing = Number(this.activePreferences.letterSpacing || 0) || 0;
        const paragraphIndent = Number(this.activePreferences.paragraphIndent || 0) || 0;
        return {
            '--reader-font-size': `${this.activePreferences.fontSize}px`,
            '--reader-font-family': this.readerFontFamilyCss,
            '--reader-line-height': String(this.activePreferences.lineHeight),
            '--reader-text-align': this.activePreferences.textAlign === 'left' ? 'left' : 'justify',
            '--reader-hyphens': this.activePreferences.hyphens ? 'auto' : 'manual',
            '--reader-letter-spacing': `${letterSpacing}em`,
            '--reader-paragraph-indent': `${paragraphIndent}em`,
            '--reader-paragraph-spacing': `${paragraphSpacing}em`,
            '--reader-paged-paragraph-spacing': `${pagedParagraphSpacing}em`,
            '--reader-content-width': this.activePreferences.contentWidthMode === 'viewport'
                ? '100%' : `${this.readerFixedContentWidth}px`,
            '--reader-page-min-height': `${pageHeight}px`,
            '--reader-page-gap': `${this.pageGap}px`,
            '--reader-page-frame-width': `${this.pageFrameWidth}px`,
            '--reader-page-measure-frame-width': `${this.pageMeasureFrameWidth}px`,
            '--reader-page-column-width': `${pageColumnWidth}px`,
            '--reader-page-padding': `${this.pagePaddingTop}px ${this.pagePaddingRight}px ${this.pagePaddingBottom}px ${this.pagePaddingLeft}px`,
            '--reader-page-padding-top': `${this.pagePaddingTop}px`,
            '--reader-page-padding-right': `${this.pagePaddingRight}px`,
            '--reader-page-padding-bottom': `${this.pagePaddingBottom}px`,
            '--reader-page-padding-left': `${this.pagePaddingLeft}px`,
            '--reader-page-media-max-height': `${Math.max(1, Math.floor(mediaHeight))}px`,
            '--reader-page-transition-duration': `${this.pageAnimationDurationMs}ms`,
            '--reader-page-shift-x': `${this.pageAnimationShiftPx}px`,
            '--reader-page-shift-y': `${Math.max(0, Math.round(this.pageAnimationShiftPx * 0.72))}px`,
            '--reader-page-enter-opacity': String(this.pageAnimationOpacityStart),
            '--reader-page-enter-scale': String(this.pageAnimationScaleStart),
        };
    }

    get readerShellStyle() {
        if (!this.isPagedMode)
            return {};

        return {
            '--reader-page-outer-gap-top': `${this.pageOuterGapTop}px`,
            '--reader-page-outer-gap-bottom': `${this.pageOuterGapBottom}px`,
            '--reader-page-outer-gap-left': `${this.pageOuterGapLeft}px`,
            '--reader-page-outer-gap-right': `${this.pageOuterGapRight}px`,
        };
    }

    get defaultMobileSettingsFooterHeight() {
        if (typeof window === 'undefined')
            return 388;

        return Math.round(Math.min(window.innerHeight * 0.46, 388));
    }

    get readerMobileFooterStyle() {
        if (!this.controlsOpen || !this.isCompactLayout)
            return {};

        const height = this.mobileSettingsPanelHeight || this.defaultMobileSettingsFooterHeight;
        return {
            '--reader-mobile-settings-height': `${height}px`,
        };
    }

    get pageGap() {
        return (this.isCompactLayout ? 18 : 32);
    }

    get availableReaderFrameWidth() {
        const scrollerWidth = (this.scrollerViewportWidth || ((this.$refs && this.$refs.scroller && this.$refs.scroller.clientWidth) || 0));
        return Math.max(280, scrollerWidth - this.configuredReaderShellHorizontalPadding);
    }

    get readerFixedContentWidth() {
        return Math.max(280, Number(this.activePreferences.contentWidth || 1040) || 1040);
    }

    get pageFrameWidth() {
        if (this.activePreferences.contentWidthMode === 'viewport')
            return this.availableReaderFrameWidth;

        return Math.min(this.readerFixedContentWidth, this.availableReaderFrameWidth);
    }

    get pageMeasureFrameWidth() {
        if (!this.isDualPagedSpread)
            return this.pageFrameWidth;

        return Math.max(280, Math.floor((this.pageFrameWidth - this.dualPageGap) / 2));
    }

    get pageMinHeight() {
        const scrollerHeight = (this.scrollerViewportHeight || ((this.$refs && this.$refs.scroller && this.$refs.scroller.clientHeight) || 0));
        if (this.isCompactLayout) {
            const visibleScrollerHeight = this.scrollerVisibleHeight;
            const availableHeight = (visibleScrollerHeight
                ? Math.min(Math.max(0, scrollerHeight || visibleScrollerHeight), visibleScrollerHeight)
                : scrollerHeight);
            return Math.max(120, availableHeight - this.configuredReaderShellVerticalPadding);
        }
        return Math.max(180, scrollerHeight - this.configuredReaderShellVerticalPadding - 2);
    }

    get pagedContentSize() {
        return {
            width: this.pageMeasureFrameWidth - this.pagePaddingLeft - this.pagePaddingRight,
            height: this.pageMinHeight - this.pagePaddingTop - this.pagePaddingBottom,
        };
    }

    get configuredReaderShellVerticalPadding() {
        return Math.max(0, this.pageOuterGapTop + this.pageOuterGapBottom);
    }

    get mobileSpacingControls() {
        return [
            {key: 'pageTop', label: this.uiText.pagePaddingTop, value: this.pagePaddingTop, kind: 'page', edge: 'top'},
            {key: 'pageBottom', label: this.uiText.pagePaddingBottom, value: this.pagePaddingBottom, kind: 'page', edge: 'bottom'},
            {key: 'pageLeft', label: this.uiText.pagePaddingLeft, value: this.pagePaddingLeft, kind: 'page', edge: 'left'},
            {key: 'pageRight', label: this.uiText.pagePaddingRight, value: this.pagePaddingRight, kind: 'page', edge: 'right'},
            {key: 'outerTop', label: this.uiText.pageOuterGapTop, value: this.pageOuterGapTop, kind: 'outer', edge: 'top'},
            {key: 'outerBottom', label: this.uiText.pageOuterGapBottom, value: this.pageOuterGapBottom, kind: 'outer', edge: 'bottom'},
            {key: 'outerLeft', label: this.uiText.pageOuterGapLeft, value: this.pageOuterGapLeft, kind: 'outer', edge: 'left'},
            {key: 'outerRight', label: this.uiText.pageOuterGapRight, value: this.pageOuterGapRight, kind: 'outer', edge: 'right'},
        ];
    }

    get activeMobileSpacingControl() {
        return this.mobileSpacingControls.find((item) => item.key === this.mobileSpacingControl)
            || this.mobileSpacingControls[1]
            || {key: 'pageBottom', label: '', value: 0, kind: 'page', edge: 'bottom'};
    }

    get isCompactLayout() {
        return !!(this.$q && this.$q.screen && this.$q.screen.lt && this.$q.screen.lt.md);
    }

    get compactChromeHidden() {
        return this.isCompactLayout && this.readerChromeHidden;
    }

    get readerChromeHidden() {
        return !!(this.bookUid && this.chromeHidden);
    }

    get showToolbarActions() {
        return this.controlsOpen;
    }

    get displayContents() {
        return this.contents.slice(0, 120);
    }

    get inlineContents() {
        return this.displayContents.slice(0, 12);
    }

    get hasContents() {
        return this.displayContents.length > 0;
    }

    get hasAnnotation() {
        return !!String(this.readerAnnotationHtml || '').trim();
    }

    get hasBookNotes() {
        return !!String(this.readerNotesAnchorId || '').trim();
    }

    get hasContentsMenu() {
        return this.hasContents || this.hasAnnotation || this.hasBookNotes;
    }

    get hasBookmarks() {
        return this.bookmarks.length > 0;
    }

    get hasSavedProgress() {
        return this.hasReaderProgressPlace(this.progress || {});
    }

    get hasReaderPlaces() {
        return this.hasSavedProgress || this.hasBookmarks;
    }

    get defaultPlacesTab() {
        if (this.hasSavedProgress)
            return 'progress';
        if (this.plainBookmarks.length)
            return 'bookmarks';
        if (this.noteBookmarks.length)
            return 'notes';
        return 'progress';
    }

    get plainBookmarks() {
        return this.bookmarks.filter((item) => !String(item.note || '').trim());
    }

    get noteBookmarks() {
        return this.bookmarks.filter((item) => String(item.note || '').trim());
    }

    get highlightColorOptions() {
        return HIGHLIGHT_COLORS;
    }

    get hasColoredBookmarks() {
        return this.bookmarks.some((item) => Boolean(normalizeHighlightColor(item && item.color)));
    }

    get filteredPlainBookmarks() {
        if (!this.bookmarkColorFilter)
            return this.plainBookmarks;
        return this.plainBookmarks.filter((item) => normalizeHighlightColor(item && item.color) === this.bookmarkColorFilter);
    }

    get filteredNoteBookmarks() {
        if (!this.bookmarkColorFilter)
            return this.noteBookmarks;
        return this.noteBookmarks.filter((item) => normalizeHighlightColor(item && item.color) === this.bookmarkColorFilter);
    }

    get hasCustomPagedTypography() {
        const prefs = this.activePreferences || {};
        const spacing = Number.isFinite(Number(prefs.paragraphSpacing)) ? Number(prefs.paragraphSpacing) : 0.8;
        return Boolean(
            prefs.hyphens
            || Math.abs(Number(prefs.letterSpacing || 0) || 0) > 0.001
            || Math.abs(Number(prefs.paragraphIndent || 0) || 0) > 0.001
            || Math.abs(spacing - 0.8) > 0.001
        );
    }

    get currentSectionTitle() {
        const current = this.contents.find((item) => item.id === this.currentSectionId);
        return (current ? current.title : '');
    }

    get currentSectionIndex() {
        return this.contents.findIndex((item) => item.id === this.currentSectionId);
    }

    get hasPrevSection() {
        return this.currentSectionIndex > 0;
    }

    get hasNextSection() {
        return this.currentSectionIndex >= 0 && this.currentSectionIndex < this.contents.length - 1;
    }

    goBack() {
        if (this.readerNoteReturnPoint) {
            this.returnFromReaderNote();
            return;
        }

        if (window.history.length > 1)
            this.$router.back();
        else
            this.$router.push('/');
    }

    toggleControls() {
        const nextOpen = !this.controlsOpen;
        if (nextOpen && this.isCompactLayout)
            this.readerControlsTab = 'text';
        this.controlsOpen = nextOpen;
        if (this.isCompactLayout)
            this.refreshCompactSettingsViewport();
        if (!nextOpen)
            this.mobileSettingsPanelHeight = 0;
        if (!nextOpen)
            this.applyPendingReaderSettingsReflow();
    }

    refreshCompactSettingsViewport() {
        if (!this.isCompactLayout)
            return;

        const refreshReaderViewport = !this.controlsOpen;
        this.$nextTick(() => {
            requestAnimationFrame(() => {
                this.updateMobileSettingsPanelHeight();
                if (refreshReaderViewport)
                    requestAnimationFrame(() => this.updateScrollerViewport());
            });
        });
    }

    updateMobileSettingsPanelHeight() {
        if (!this.controlsOpen || !this.isCompactLayout || typeof window === 'undefined') {
            this.mobileSettingsPanelHeight = 0;
            return;
        }

        const panel = this.$refs && this.$refs.readerToolbarActions;
        const rect = panel && panel.getBoundingClientRect ? panel.getBoundingClientRect() : null;
        const fallback = this.defaultMobileSettingsFooterHeight;
        const measured = rect && rect.height
            ? Math.ceil(Math.max(0, window.innerHeight - rect.top))
            : fallback;
        const shouldKeepFullHeight = ['text', 'page'].includes(this.readerControlsTab);
        const nextHeight = Math.max(
            shouldKeepFullHeight ? fallback : 128,
            Math.min(fallback, measured),
        );

        this.mobileSettingsPanelHeight = nextHeight;
    }

    toggleContentsDialog() {
        const nextOpen = !this.contentsDialogOpen;
        this.contentsPanelView = 'contents';
        this.contentsDialogOpen = nextOpen;
    }

    showReaderAnnotation() {
        if (this.hasAnnotation)
            this.contentsPanelView = 'annotation';
    }

    showReaderNotes() {
        if (!this.hasBookNotes)
            return;

        this.jumpToReaderAnchor(this.readerNotesAnchorId, {
            returnPoint: this.captureReaderNoteReturnPoint(),
        });
    }

    showContentsList() {
        this.contentsPanelView = 'contents';
    }

    closeContentsDialog() {
        this.contentsDialogOpen = false;
        this.contentsPanelView = 'contents';
    }

    toggleHelpDialog() {
        this.helpDialogOpen = !this.helpDialogOpen;
    }

    async setReaderChromeHidden(hidden = false) {
        const nextHidden = !!hidden;
        if (this.chromeHidden === nextHidden)
            return;

        const transitionId = ++this.compactChromeTransitionId;
        this.beginLayoutRefresh(this.isCompactLayout ? 'compact-chrome' : 'reader-chrome');
        if (this.isPagedMode) {
            // A second center tap can arrive while pagination for the first
            // chrome state is still running. Cancel that geometry immediately;
            // waiting for the later ResizeObserver callback lets the stale job
            // keep the compact-chrome pending flags alive indefinitely.
            if (this.pagedBuildInProgress)
                this.pagedBuildNeedsRefresh = true;
            this.compactChromePagedBuildPending = true;
            this.compactChromeAwaitingCalibration = true;
            this.compactChromeInitialTotalPages = Math.max(1, this.totalPages || 1);
            this.compactChromeLatestTotalPages = this.compactChromeInitialTotalPages;
            this.beginCompactChromeStatusHold(2600);
        }
        this.touchCompactChromeBuildActivity();
        this.cancelCompactChromeBuildPendingClear();
        await this.afterLayoutRefreshPaint();
        if (transitionId !== this.compactChromeTransitionId)
            return;

        this.chromeHidden = nextHidden;
        if (this.chromeHidden) {
            const hadOpenControls = this.controlsOpen;
            this.controlsOpen = false;
            this.contentsDialogOpen = false;
            this.contentsPanelView = 'contents';
            this.helpDialogOpen = false;
            if (hadOpenControls)
                this.applyPendingReaderSettingsReflow();
        }

        this.$nextTick(() => {
            if (transitionId !== this.compactChromeTransitionId)
                return;
            this.runAfterLayoutRefreshPaint(async() => {
                if (transitionId !== this.compactChromeTransitionId)
                    return;
                if (this.pagedBuildInProgress)
                    await this.waitForPagedBuildIdle(2400);
                if (transitionId !== this.compactChromeTransitionId)
                    return;
                this.updateScrollerViewport();
                requestAnimationFrame(() => {
                    if (transitionId !== this.compactChromeTransitionId)
                        return;
                    if (this.isPagedMode)
                        this.setCurrentPagedPage(this.currentPageIndex, false);
                    this.endLayoutRefresh(180);
                    if (this.compactChromePagedBuildPending) {
                        this.compactChromeAwaitingCalibration = false;
                        this.scheduleCompactChromeBuildPendingClear(760);
                    }
                });
            });
        });
    }

    async toggleCompactChromeVisibility() {
        await this.setReaderChromeHidden(!this.readerChromeHidden);
    }

    toggleSearchDialog() {
        if (!this.isPagedMode)
            return;

        this.searchDialogOpen = !this.searchDialogOpen;
    }

    adjustDebugBottomCompensation(direction = 1) {
        const fontSize = Math.max(14, Number(this.activePreferences.fontSize || 18) || 18);
        const lineHeight = Math.max(1.15, Number(this.activePreferences.lineHeight || 1.7) || 1.7);
        const step = Math.max(8, Math.round(fontSize * lineHeight));
        const delta = (direction < 0 ? -step : step);

        if (this.isCompactLayout) {
            this.dynamicBottomClipCompensationCompact = Math.max(0, Math.min(240, (Number(this.dynamicBottomClipCompensationCompact || 0) || 0) + delta));
        } else {
            this.dynamicBottomClipCompensationRegular = Math.max(0, Math.min(320, (Number(this.dynamicBottomClipCompensationRegular || 0) || 0) + delta));
        }

        const geometryKey = this.getBottomClipCompensationGeometryKey();
        this.bottomClipCompensationGeometryKey = geometryKey || this.bottomClipCompensationGeometryKey;
        this.bottomClipCompensationPendingKey = '';
        this.rememberBottomClipCompensation(geometryKey, this.currentDynamicBottomClipCompensation);
        if (geometryKey)
            this.bottomClipCalibrationAttemptsByGeometry.set(geometryKey, 0);
        this.resetBottomClipCalibrationSample();
        this.reflowReaderLayout();
    }

    formatReaderHomePercent(value) {
        return Math.max(0, Math.min(100, Math.round((Number(value || 0) || 0) * 100)));
    }

    async loadReaderHome() {
        if (this.isStandaloneMode || this.bookUid)
            return;

        this.readerHomeLoading = true;
        this._pagedHighlightBaseOffsetsCache = null;
        this._lazyImages?.disconnect();
        this._lazyImages = null;
        this.error = '';
        this.loading = false;
        this.bookPreparing = false;
        this.readerHtml = '';
        this.readerImageSources = [];
        this.readerAnnotationHtml = '';
        this.readerNotesAnchorId = '';
        this.readerPageFootnotes.clear();
        this.documentSearchText?.stop();
        this.documentSearchText = null;
        this.contents = [];
        this.bookmarks = [];
        this.title = this.uiText.readerHomeTitle;
        this.authorLine = '';
        this.seriesLine = '';
        this.$root.setAppTitle(this.uiText.readerHomeTitle);

        try {
            const api = this.$root.api;
            if (api && typeof api.updateConfig === 'function')
                await api.updateConfig();

            if (api && typeof api.getUserReadingLibrary === 'function' && this.readerHomeAuthorized) {
                const result = await api.getUserReadingLibrary({
                    state: this.readerHomeFilter,
                    sort: this.readerHomeSort,
                    query: this.readerHomeSearch,
                    limit: 300,
                });
                this.readerProgressGeneration = Math.max(0, parseInt(result && result.progressGeneration, 10) || 0);
                this.readerHomeCounters = Object.assign({all: 0, reading: 0, read: 0, hidden: 0}, result.counters || {});
                this.readerHomeBooks = Array.isArray(result.items)
                    ? result.items.filter((book) => String(book.bookUid || '').trim())
                    : [];
            } else {
                const current = this.$store.state.config.currentUserProfile || {};
                this.readerHomeCounters = {all: 0, reading: 0, read: 0, hidden: 0};
                this.readerHomeBooks = Array.isArray(current.currentReading)
                    ? current.currentReading.filter((book) => String(book.bookUid || '').trim())
                    : [];
                this.readerHomeCounters.reading = this.readerHomeBooks.length;
                this.readerHomeCounters.all = this.readerHomeBooks.length;
            }
        } catch (e) {
            this.error = e.message || String(e);
        } finally {
            this.readerHomeLoading = false;
        }
    }

    openReaderReplacement(book) {
        this.readerReplacementSource = {...book};
        this.readerReplacementProfile = this.currentUserId;
        const savedTitle = String(book && book.title || '').trim();
        this.readerReplacementTitle = (savedTitle && savedTitle !== 'Книга недоступна' && savedTitle !== 'Без названия')
            ? savedTitle
            : '';
        this.readerReplacementAuthor = String(book && book.author || '').trim();
        this.readerReplacementBooks = [];
        this.readerReplacementSelected = '';
        this.readerReplacementTotal = 0;
        this.readerReplacementSearched = false;
        this.readerReplacementError = '';
        this.readerReplacementOpen = true;
        if (this.readerReplacementTitle || this.readerReplacementAuthor)
            this.searchReaderReplacement();
    }

    async searchReaderReplacement() {
        if (this.readerReplacementBusy || this.readerReplacementSaving) return;
        const source = this.readerReplacementSource;
        this.readerReplacementBusy = true;
        this.readerReplacementError = '';
        this.readerReplacementBooks = [];
        this.readerReplacementSelected = '';
        this.readerReplacementSearched = false;
        try {
            const result = await this.$root.api.searchReaderReplacement(this.readerReplacementTitle, this.readerReplacementAuthor);
            if (source !== this.readerReplacementSource || this.readerReplacementProfile !== this.currentUserId) return;
            this.readerReplacementBooks = Array.isArray(result.found) ? result.found.filter(book => book._uid !== source.bookUid) : [];
            this.readerReplacementTotal = Number(result.totalFound) || 0;
            this.readerReplacementSearched = true;
        } catch (e) {
            if (source === this.readerReplacementSource) this.readerReplacementError = e.message || String(e);
        } finally {
            this.readerReplacementBusy = false;
        }
    }

    async saveReaderReplacement() {
        if (this.readerReplacementSaving || !this.readerReplacementSelected) return;
        if (this.readerReplacementProfile !== this.currentUserId) {
            this.readerReplacementError = 'Профиль изменился. Закройте окно и повторите выбор книги';
            return;
        }
        this.readerReplacementSaving = true;
        this.readerReplacementError = '';
        try {
            const source = this.readerReplacementSource;
            await this.$root.api.relinkReaderBook(source.bookUid, this.readerReplacementSelected, source.revision);
            this.readerReplacementOpen = false;
            await this.loadReaderHome();
            this.$root.notify.success('Позиция чтения и закладки перенесены', '', this.readerNotifyOptions);
        } catch (e) {
            this.readerReplacementError = e.message || String(e);
        } finally {
            this.readerReplacementSaving = false;
        }
    }

    openReaderHomeBook(book = {}) {
        const bookUid = String(book.bookUid || '').trim();
        if (!bookUid)
            return;

        this.$router.push({path: '/reader', query: {bookUid}});
    }

    setReaderHomeFilter(value = 'reading') {
        const nextValue = String(value || 'reading').trim();
        if (this.readerHomeFilter === nextValue)
            return;

        this.readerHomeFilter = nextValue;
        this.loadReaderHome();// no await
    }

    async removeReaderHomeBook(book = {}) {
        const bookUid = String(book.bookUid || '').trim();
        if (!bookUid)
            return;

        const confirmed = await this.$root.stdDialog.confirm(
            this.uiText.removeReadingConfirm.replace('{title}', String(book.title || this.uiText.untitledBook)),
            this.uiText.readerHomeTitle,
        );
        if (!confirmed)
            return;

        try {
            await this.$root.api.updateReaderProgress(bookUid, {
                hidden: true,
                percent: Number(book.percent || 0) || 0,
                sectionId: String(book.sectionId || '').trim(),
                generation: this.readerProgressGeneration,
            });
            await this.loadReaderHome();
            this.$root.notify.success(this.uiText.removeReadingSuccess, '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.stdDialog.alert(e.message || String(e), this.uiText.error);
        }
    }

    async restoreReaderHomeBook(book = {}) {
        const bookUid = String(book.bookUid || '').trim();
        if (!bookUid)
            return;

        try {
            await this.$root.api.updateReaderProgress(bookUid, {
                hidden: false,
                percent: Number(book.percent || 0) || 0,
                sectionId: String(book.sectionId || '').trim(),
                generation: this.readerProgressGeneration,
            });
            await this.loadReaderHome();
            this.$root.notify.success(this.uiText.restoreReadingSuccess, '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.stdDialog.alert(e.message || String(e), this.uiText.error);
        }
    }

    async resetReaderHomeProgress() {
        if (this.readerHomeResetting || !(Number(this.readerHomeCounters.all || 0) > 0))
            return;

        const profile = this.currentSelectedProfile || {};
        const profileName = String(profile.name || profile.login || this.uiText.profile).trim();
        const confirmed = await this.$root.stdDialog.confirm(
            this.uiText.resetReaderProgressConfirm.replace('{profile}', profileName),
            this.uiText.resetReaderProgress,
            {
                dialogClass: 'std-dialog-card--reader',
                dialogStyle: this.readerDialogStyle,
                okLabel: this.uiText.resetReaderProgressAction,
            },
        );
        if (!confirmed)
            return;

        this.readerHomeResetting = true;
        try {
            const result = await this.$root.api.clearReaderProgress();
            this.readerProgressGeneration = Math.max(0, parseInt(result && result.generation, 10) || 0);
            this.clearStoredReaderProgress('', {
                all: true,
                bookUids: Array.isArray(result && result.bookUids) ? result.bookUids : [],
            });
            await this.loadReaderHome();
            this.$root.notify.success(this.uiText.resetReaderProgressSuccess, '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.stdDialog.alert(e.message || String(e), this.uiText.error);
        } finally {
            this.readerHomeResetting = false;
        }
    }

    resetDebugBottomCompensation() {
        if (this.isCompactLayout)
            this.dynamicBottomClipCompensationCompact = 0;
        else
            this.dynamicBottomClipCompensationRegular = 0;

        const geometryKey = this.getBottomClipCompensationGeometryKey();
        this.bottomClipCompensationGeometryKey = geometryKey || this.bottomClipCompensationGeometryKey;
        this.bottomClipCompensationPendingKey = '';
        this.rememberBottomClipCompensation(geometryKey, 0);
        if (geometryKey)
            this.bottomClipCalibrationAttemptsByGeometry.set(geometryKey, 0);
        this.resetBottomClipCalibrationSample();
        this.reflowReaderLayout();
    }

    toggleInlineContents() {
        this.inlineContentsVisible = !this.inlineContentsVisible;
    }

    toggleReaderMeta() {
        if (!this.isCompactLayout)
            return;
        this.readerMetaExpanded = !this.readerMetaExpanded;
    }

    toggleBookmarksDialog(tab = '') {
        if (tab)
            this.currentPlacesTab = tab;
        this.bookmarksDialogOpen = !this.bookmarksDialogOpen;
    }

    openPlacesDialog(tab = '') {
        this.currentPlacesTab = (tab || this.defaultPlacesTab);
        this.bookmarksDialogOpen = true;
    }

    async setReadMode(mode = 'scroll') {
        const nextMode = (mode === 'paged' ? 'paged' : 'scroll');
        if (this.activePreferences.readMode === nextMode)
            return;

        this.updateActivePreferences({
            readMode: nextMode,
        });
        this.savePreferencesDebounced();
        // On desktop the settings panel is an overlay, so it is safe to rebuild
        // immediately. Deferring a mode switch hides the scroll content at once
        // but never starts pagination until the panel is closed, leaving the
        // preparing sheet on screen indefinitely. Compact settings still defer
        // because their sheet temporarily changes the usable viewport height.
        this.requestReaderSettingsReflow({immediate: !this.isCompactLayout});
    }

    async setPagedDirection(direction = 'vertical') {
        const nextDirection = (direction === 'horizontal' ? 'horizontal' : 'vertical');
        if (this.activePreferences.pagedDirection === nextDirection)
            return;

        this.updateActivePreferences({
            pagedDirection: nextDirection,
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    setPageFootnotes(visible) {
        if (this.showPageFootnotes === visible)
            return;

        this.capturePendingReflowAnchor(!this.pendingReflowAnchor);
        this.preferences = {...this.preferences, showPageFootnotes: visible};
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    async setContentWidthMode(mode = 'fixed') {
        this.updateActivePreferences({
            contentWidthMode: (mode === 'viewport' ? 'viewport' : 'fixed'),
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    async setPagedSpreadMode(mode = 'single') {
        const nextMode = (mode === 'dual' ? 'dual' : 'single');
        if (this.activePreferences.pagedSpreadMode === nextMode)
            return;

        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            pagedSpreadMode: nextMode,
        });
        this.currentPageIndex = this.isDualPagedSpread
            ? this.currentPageIndex - (this.currentPageIndex % 2)
            : this.currentPageIndex;
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    async changeDualPageGap(delta = 0) {
        const next = Math.max(0, Math.min(240, this.dualPageGap + (Number(delta || 0) || 0)));
        if (next === this.dualPageGap)
            return;

        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            dualPageGap: next,
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow({previewSpacing: true});
    }

    async changePagePadding(edge = '', delta = 0) {
        const map = {
            top: ['pagePaddingTop', this.pagePaddingTop, 160],
            bottom: ['pagePaddingBottom', this.pagePaddingBottom, 160],
            left: ['pagePaddingLeft', this.pagePaddingLeft, 200],
            right: ['pagePaddingRight', this.pagePaddingRight, 200],
        };
        const target = map[edge];
        if (!target)
            return;

        const [key, current, max] = target;
        const next = Math.max(0, Math.min(max, current + (Number(delta || 0) || 0)));
        if (next === current)
            return;

        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            [key]: next,
        });
        this.showPagePaddingPreview(edge);
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow({previewSpacing: true});
    }

    async changePageVerticalPadding(delta = 0) {
        const nextTop = Math.max(0, Math.min(160, this.pagePaddingTop + (Number(delta || 0) || 0)));
        const nextBottom = Math.max(0, Math.min(160, this.pagePaddingBottom + (Number(delta || 0) || 0)));
        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            pagePaddingTop: nextTop,
            pagePaddingBottom: nextBottom,
            pageVerticalPadding: nextTop,
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow({previewSpacing: true});
    }

    async changePageHorizontalPadding(delta = 0) {
        const nextLeft = Math.max(0, Math.min(200, this.pagePaddingLeft + (Number(delta || 0) || 0)));
        const nextRight = Math.max(0, Math.min(200, this.pagePaddingRight + (Number(delta || 0) || 0)));
        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            pagePaddingLeft: nextLeft,
            pagePaddingRight: nextRight,
            pageHorizontalPadding: nextLeft,
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow({previewSpacing: true});
    }

    async changePageOuterGap(edge = '', delta = 0) {
        const map = {
            top: ['pageOuterGapTop', this.pageOuterGapTop],
            bottom: ['pageOuterGapBottom', this.pageOuterGapBottom],
            left: ['pageOuterGapLeft', this.pageOuterGapLeft],
            right: ['pageOuterGapRight', this.pageOuterGapRight],
        };
        const target = map[edge];
        this.capturePendingReflowAnchor(true);
        if (!target) {
            const nextTop = Math.max(0, Math.min(160, this.pageOuterGapTop + (Number(edge || delta || 0) || 0)));
            const nextBottom = Math.max(0, Math.min(160, this.pageOuterGapBottom + (Number(edge || delta || 0) || 0)));
            this.updateActivePreferences({
                pageOuterGapTop: nextTop,
                pageOuterGapBottom: nextBottom,
                pageOuterGap: nextTop,
            });
        } else {
            const [key, current] = target;
            const next = Math.max(0, Math.min(160, current + (Number(delta || 0) || 0)));
            if (next === current)
                return;

            this.updateActivePreferences({
                [key]: next,
            });
        }
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow({previewSpacing: true});
    }

    setMobileSpacingControl(key = '') {
        const next = this.mobileSpacingControls.find((item) => item.key === key);
        if (!next)
            return;

        this.mobileSpacingControl = next.key;
    }

    changeMobileSpacingControl(delta = 0) {
        const control = this.activeMobileSpacingControl;
        if (!control)
            return;

        if (control.kind === 'outer') {
            this.changePageOuterGap(control.edge, delta);
            return;
        }

        this.changePagePadding(control.edge, delta);
    }

    setPageAnimation(mode = 'soft') {
        this.updateActivePreferences({
            pageAnimation: (['none', 'soft', 'slide'].includes(mode) ? mode : 'soft'),
        });
        this.savePreferencesDebounced();
    }

    setPageAnimationSpeed(speed = 'normal') {
        this.updateActivePreferences({
            pageAnimationSpeed: (['fast', 'normal', 'slow'].includes(speed) ? speed : 'normal'),
        });
        this.savePreferencesDebounced();
    }

    setStatusBarVisible(enabled = true) {
        this.updateActivePreferences({
            showStatusBar: !!enabled,
        });
        this.savePreferencesDebounced();
    }

    setStatusBarOption(key = '', enabled = false) {
        const allowed = ['statusBarClock', 'statusBarProgressBar', 'statusBarRemaining'];
        if (!allowed.includes(key))
            return;

        this.updateActivePreferences({
            [key]: !!enabled,
        });
        this.savePreferencesDebounced();
    }

    setStatusBarAlign(align = 'center') {
        this.updateActivePreferences({
            statusBarAlign: (align === 'edge' ? 'edge' : 'center'),
        });
        this.savePreferencesDebounced();
    }

    setStatusBarProgressPosition(position = 'bottom') {
        this.updateActivePreferences({
            statusBarProgressPosition: (position === 'side' ? 'side' : 'bottom'),
        });
        this.savePreferencesDebounced();
    }

    changeStatusBarSize(delta = 0) {
        const next = Math.max(10, Math.min(18, this.statusBarSize + (Number(delta || 0) || 0)));
        this.updateActivePreferences({
            statusBarSize: next,
        });
        this.savePreferencesDebounced();
    }

    setReaderControlsTab(tab = 'text') {
        const next = ['text', 'page', 'background', 'status'].includes(tab) ? tab : 'text';
        if (this.readerControlsTab === next)
            return;

        this.readerControlsTab = next;
        if (this.isCompactLayout && this.controlsOpen)
            this.refreshCompactSettingsViewport();
    }

    async resetReaderAppearance() {
        const dialog = this.$root && this.$root.stdDialog;
        const confirmed = dialog
            ? await dialog.confirm(this.uiText.resetReaderAppearanceConfirm, this.uiText.resetReaderAppearance, {
                dialogClass: 'std-dialog-card--reader',
                dialogStyle: this.readerDialogStyle,
            })
            : true;
        if (!confirmed)
            return;

        if (this.savePreferencesDebounced && this.savePreferencesDebounced.cancel)
            this.savePreferencesDebounced.cancel();

        this.preferences = _.cloneDeep(this.defaultReaderPreferences);
        this.setThemeDraft({theme: this.preferences.theme, followAppTheme: false});
        this.requestReaderSettingsReflow();
        try {
            await this.persistPreferences();
        } catch (e) {
            if ((e && e.message) !== 'need_profile_login')
                throw e;
        }

        if (this.$root && this.$root.notify)
            this.$root.notify.success(this.uiText.resetReaderAppearanceSuccess, '', this.readerNotifyOptions);
    }

    setBackgroundTransparency(key = '', enabled = false) {
        const allowed = ['backgroundTransparentPages', 'backgroundTransparentStatus'];
        if (!allowed.includes(key))
            return;

        this.updateActivePreferences({
            [key]: !!enabled,
        });
        this.savePreferencesDebounced();
    }

    changeEinkContrast(delta = 0) {
        if (this.effectiveReaderTheme !== 'eink')
            return;
        this.updateActivePreferences({
            einkContrast: Math.max(72, Math.min(100, (Number(this.activePreferences.einkContrast || 92) || 92) + delta)),
        });
        this.savePreferencesDebounced();
    }

    changeEinkPaperTone(delta = 0) {
        if (this.effectiveReaderTheme !== 'eink')
            return;
        this.updateActivePreferences({
            einkPaperTone: Math.max(84, Math.min(99, (Number(this.activePreferences.einkPaperTone || 94) || 94) + delta)),
        });
        this.savePreferencesDebounced();
    }

    changeEinkInkTone(delta = 0) {
        if (this.effectiveReaderTheme !== 'eink')
            return;
        this.updateActivePreferences({
            einkInkTone: Math.max(4, Math.min(26, (Number(this.activePreferences.einkInkTone || 10) || 10) + delta)),
        });
        this.savePreferencesDebounced();
    }

    updateActivePreferences(patch = {}) {
        const scopedPatch = {};
        const globalPatch = {};
        for (const [key, value] of Object.entries(patch || {})) {
            if (readerDeviceScopedPreferenceKeys.has(key))
                scopedPatch[key] = value;
            else
                globalPatch[key] = value;
        }
        const hasScopedPatch = Object.keys(scopedPatch).length > 0;
        const hasGlobalPatch = Object.keys(globalPatch).length > 0;
        const deviceProfileKey = this.activeReaderDeviceProfileKey;

        if (this.effectiveReaderTheme === 'eink') {
            const currentEinkProfile = this.preferences.einkProfile || {};
            const nextEinkProfile = Object.assign({}, currentEinkProfile, globalPatch);
            if (hasScopedPatch) {
                nextEinkProfile[deviceProfileKey] = Object.assign(
                    {},
                    currentEinkProfile[deviceProfileKey] || {},
                    scopedPatch,
                );
            }
            this.preferences = Object.assign({}, this.preferences, {
                einkProfile: nextEinkProfile,
            });
            return;
        }

        const nextPreferences = Object.assign({}, this.preferences, globalPatch);
        if (hasScopedPatch) {
            nextPreferences[deviceProfileKey] = Object.assign(
                {},
                this.preferences[deviceProfileKey] || {},
                scopedPatch,
            );
        }

        if (hasGlobalPatch || hasScopedPatch)
            this.preferences = nextPreferences;
    }

    attachScrollerObserver() {
        this.detachScrollerObserver();
        if (typeof ResizeObserver === 'undefined' || !this.$refs || !this.$refs.scroller)
            return;

        this.resizeObserver = new ResizeObserver(() => {
            if (this.controlsOpen)
                return;
            if (
                this.isCompactLayout
                && this.isPagedMode
                && Date.now() < (Number(this.compactChromeViewportRefreshSuppressedUntil || 0) || 0)
            )
                return;
            this.scheduleViewportRefresh({calibrate: false, measureBeforePaint: true});
        });
        this.resizeObserver.observe(this.$refs.scroller);
    }

    detachScrollerObserver() {
        if (this.resizeObserver) {
            this.resizeObserver.disconnect();
            this.resizeObserver = null;
        }
    }

    suspendViewportRefreshForVisibility() {
        this.viewportResumePending = true;
        this.viewportResumeNeedsCalibration = true;
        this.viewportResumeGuardUntil = 0;
        if (this.viewportResumeTimer) {
            clearTimeout(this.viewportResumeTimer);
            this.viewportResumeTimer = null;
        }
        if (this.viewportRefreshFrame) {
            cancelAnimationFrame(this.viewportRefreshFrame);
            this.viewportRefreshFrame = 0;
        }
        if (this.pagedViewportFrame) {
            cancelAnimationFrame(this.pagedViewportFrame);
            this.pagedViewportFrame = 0;
            this.pagedViewportBuildQueued = false;
        }
    }

    resumeViewportRefreshAfterVisibility() {
        // Mobile browsers restore their system bars in several steps after the
        // screen is unlocked. Keep the last committed page geometry until that
        // burst becomes quiet instead of paginating every intermediate height.
        this.viewportResumePending = true;
        this.viewportResumeNeedsCalibration = true;
        this.viewportResumeGuardUntil = Date.now() + 520;
        this.scheduleDeferredViewportRefresh();
    }

    scheduleDeferredViewportRefresh(delayMs = 0) {
        if (this.viewportResumeTimer)
            clearTimeout(this.viewportResumeTimer);

        const remainingGuard = Math.max(0, this.viewportResumeGuardUntil - Date.now());
        const waitMs = Math.max(80, remainingGuard, Math.round(Number(delayMs || 0) || 0));
        this.viewportResumeTimer = setTimeout(() => {
            this.viewportResumeTimer = null;
            if (typeof document !== 'undefined' && document.visibilityState === 'hidden')
                return;

            const remaining = Math.max(0, this.viewportResumeGuardUntil - Date.now());
            if (remaining > 0) {
                this.scheduleDeferredViewportRefresh(remaining);
                return;
            }

            const shouldRefresh = this.viewportResumePending;
            const calibrate = this.viewportResumeNeedsCalibration;
            this.viewportResumePending = false;
            this.viewportResumeNeedsCalibration = false;
            this.viewportResumeGuardUntil = 0;
            if (shouldRefresh)
                this.scheduleViewportRefresh({calibrate});
        }, waitMs);
    }

    deferViewportRefreshForVisibility(calibrate = true) {
        const hidden = (typeof document !== 'undefined' && document.visibilityState === 'hidden');
        const guarded = Date.now() < (Number(this.viewportResumeGuardUntil || 0) || 0);
        if (!hidden && !guarded)
            return false;

        this.viewportResumePending = true;
        this.viewportResumeNeedsCalibration = this.viewportResumeNeedsCalibration || !!calibrate;
        if (guarded) {
            // Debounce the tail of the visualViewport/browser-toolbar resize
            // burst, while keeping a firm initial guard after visibility resumes.
            this.viewportResumeGuardUntil = Math.max(this.viewportResumeGuardUntil, Date.now() + 220);
            this.scheduleDeferredViewportRefresh();
        }
        return true;
    }

    scheduleViewportRefresh({calibrate = true, measureBeforePaint = false} = {}) {
        if (typeof window === 'undefined')
            return;
        if (this.deferViewportRefreshForVisibility(calibrate))
            return;
        // ResizeObserver runs before paint. Hide a clipped sheet in this frame
        // while keeping pagination scheduled separately.
        if (measureBeforePaint && this.isPagedMode)
            this.measureScrollerViewport();

        if (this.isPagedMode)
            this.bottomClipViewportActivityAt = Date.now();
        if (this.isPagedMode)
            this.resetBottomClipCalibrationSample();
        if (calibrate)
            this.requestBottomClipCalibration();

        if (this.compactChromePagedBuildPending && this.isPagedMode)
            this.cancelCompactChromeBuildPendingClear();
        if (this.compactChromePagedBuildPending)
            this.touchCompactChromeBuildActivity();

        if (this.viewportRefreshFrame)
            return;

        this.viewportRefreshFrame = requestAnimationFrame(() => {
            this.viewportRefreshFrame = 0;
            if (this.deferViewportRefreshForVisibility(calibrate))
                return;
            this.updateScrollerViewport();
            this.$nextTick(() => this.flushPendingReaderAnchorJump());
        });
    }

    updateScrollerViewport() {
        // The compact settings sheet temporarily consumes most of the flex
        // viewport. It is an overlay, not a new canonical page size.
        if (this.isCompactLayout && this.isPagedMode && this.controlsOpen)
            return;

        this.measureScrollerViewport();
        if (this.isPagedMode) {
            if (!this.scrollerViewportWidth || !this.scrollerViewportHeight)
                return;
            this.syncBottomClipCompensationGeometry();
            const signature = this.getPagedLayoutSignature();
            // loadReader owns the initial pagination pass. Viewport callbacks fired by
            // its placeholder/status UI must not start a second build against the
            // same measurement node. Compare the usable page, which can stay the same
            // even while the scroller resizes behind the visual viewport.
            if (this.loading || this.bookPreparing) {
                if (this.pagedBuildInProgress && signature !== this.pagedBuildSignature)
                    this.pagedBuildNeedsRefresh = true;
                return;
            }

            const calibrationKey = this.getBottomClipCompensationGeometryKey();
            if (
                this.pagedPages.length
                && signature
                && signature === this.pagedLayoutSignature
                && calibrationKey === this.pagedCommittedCalibrationKey
            ) {
                if (this.compactChromePagedBuildPending)
                    this.touchCompactChromeBuildActivity();
                if (this.bottomClipCalibrationPending)
                    this.scheduleBottomClipCalibration();
                return;
            }

            if (this.pagedBuildInProgress) {
                if (signature !== this.pagedBuildSignature)
                    this.pagedBuildNeedsRefresh = true;
                return;
            }

            this.capturePendingReflowAnchor(false, {preferStable: true});
            if (this.compactChromePagedBuildPending)
                this.touchCompactChromeBuildActivity();
            this.schedulePagedViewportBuild();
            return;
        }
        this.applyVerticalSectionAlignment();
    }

    measureScrollerViewport() {
        const scroller = this.$refs?.scroller;
        const width = scroller?.clientWidth || 0;
        const height = scroller?.clientHeight || 0;
        if (width && height && (width !== this.scrollerViewportWidth || height !== this.scrollerViewportHeight))
            this.clearPagedOrientation();
        this.scrollerViewportWidth = width;
        this.scrollerViewportHeight = height;
        this.scrollerVisibleHeight = this.measureCompactVisibleScrollerHeight(scroller);
    }

    clearPagedOrientation() {
        if (this.pagedOrientationTimer !== null) {
            clearTimeout(this.pagedOrientationTimer);
            this.pagedOrientationTimer = null;
        }
    }

    schedulePagedViewportBuild() {
        if (typeof window === 'undefined')
            return;
        if (this.pagedBuildInProgress) {
            this.pagedBuildNeedsRefresh = true;
            return;
        }

        if (this.pagedViewportBuildQueued)
            return;

        if (this.compactChromePagedBuildPending && this.isPagedMode)
            this.cancelCompactChromeBuildPendingClear();
        if (this.compactChromePagedBuildPending)
            this.touchCompactChromeBuildActivity();

        if (this.pagedViewportFrame) {
            cancelAnimationFrame(this.pagedViewportFrame);
            this.pagedViewportFrame = 0;
        }

        this.pagedViewportBuildQueued = true;
        const scheduledBuildVersion = this.pagedBuildJobId;
        this.$nextTick(() => {
            this.pagedViewportFrame = requestAnimationFrame(async() => {
                this.pagedViewportFrame = 0;
                if (!this.isPagedMode) {
                    this.pagedViewportBuildQueued = false;
                    return;
                }

                let retryViewportBuild = false;
                try {
                    await this.waitForStablePagedStage();
                    if (this.deferViewportRefreshForVisibility(true))
                        return;
                    if (
                        !this.isPagedMode
                        || this.loading
                        || this.bookPreparing
                        || scheduledBuildVersion !== this.pagedBuildJobId
                    )
                        return;

                    // A build may have started while the queued frame was waiting for
                    // fonts/layout. Let that owner finish instead of sharing pageMeasure.
                    if (this.pagedBuildInProgress) {
                        this.pagedBuildNeedsRefresh = true;
                        return;
                    }

                    // The viewport can return to its last committed geometry
                    // while this job is waiting for the stage to settle (for
                    // example after a quick tablet rotation there and back).
                    // In that case the existing pages are already correct and
                    // starting another full pagination pass would be redundant.
                    const settledSignature = this.getPagedLayoutSignature();
                    const settledCalibrationKey = this.getBottomClipCompensationGeometryKey();
                    if (
                        this.pagedPages.length
                        && settledSignature
                        && settledSignature === this.pagedLayoutSignature
                        && settledCalibrationKey === this.pagedCommittedCalibrationKey
                    )
                        return;

                    const viewportBuildJobId = ++this.pagedBuildJobId;
                    const buildCommitted = await this.buildPagedPagesChunked(viewportBuildJobId);
                    if (viewportBuildJobId !== this.pagedBuildJobId)
                        return;
                    if (!buildCommitted) {
                        const measureHost = (this.$refs ? this.$refs.pageMeasure : null);
                        retryViewportBuild = !!(
                            measureHost
                            && measureHost.querySelector('.reader-html')
                        );
                        return;
                    }
                    if (this.restorePending)
                        this.scheduleRestoreProgressRetry();
                    else if (this.restorePendingReflowAnchor())
                        this.captureStableReaderStatus(true);
                    else
                        this.syncPagedProgress(false);
                    if (this.bottomClipCalibrationPending)
                        this.scheduleBottomClipCalibration();
                } finally {
                    this.pagedViewportBuildQueued = false;
                    if (
                        retryViewportBuild
                        && this.isPagedMode
                        && !this.loading
                        && !this.bookPreparing
                    )
                        this.schedulePagedViewportBuild();
                }
            });
        });
    }

    async waitForPagedBuildIdle(timeoutMs = 1600) {
        const startedAt = Date.now();
        while (this.pagedBuildInProgress && (Date.now() - startedAt) < timeoutMs)
            await this.waitForAnimationFrames(1);
        return !this.pagedBuildInProgress;
    }

    requestBottomClipCalibration() {
        this.bottomClipCalibrationPending = true;
    }

    getPagedLayoutSignature() {
        if (!this.isPagedMode)
            return '';

        return [
            (this.isCompactLayout ? 'compact' : 'regular'),
            Math.round(Number(this.pageFrameWidth || 0) || 0),
            Math.round(Number(this.pageMeasureFrameWidth || 0) || 0),
            Math.round(Number(this.pageMinHeight || 0) || 0),
            Math.round(Number(this.currentDynamicBottomClipCompensation || 0) || 0),
            this.layoutSignatureForPreferences(this.activePreferences),
            this.readerSourceKey,
        ].join('|');
    }

    takePagedLayoutCacheEntry(cacheKey = '') {
        const key = String(cacheKey || '').trim();
        if (!key || !this.pagedLayoutCache.has(key))
            return null;

        const entry = this.pagedLayoutCache.get(key) || null;
        this.pagedLayoutCache.delete(key);
        return entry;
    }

    storePagedLayoutCacheEntry(cacheKey = '', entry = null) {
        const key = String(cacheKey || '').trim();
        if (!key || !entry)
            return;

        this.pagedLayoutCache.delete(key);
        this.pagedLayoutCache.set(key, entry);
        while (this.pagedLayoutCache.size > this.pagedLayoutCacheLimit) {
            let leastUsefulKey = '';
            let leastUsefulScore = Infinity;
            for (const [candidateKey, candidate] of this.pagedLayoutCache.entries()) {
                const score = (candidate && candidate.type === 'complete')
                    ? 100
                    : Math.max(0, Number(candidate && candidate.buildProgressPercent) || 0);
                if (score >= leastUsefulScore)
                    continue;
                leastUsefulKey = candidateKey;
                leastUsefulScore = score;
            }
            if (!leastUsefulKey)
                break;
            this.pagedLayoutCache.delete(leastUsefulKey);
        }
    }

    cancelCompactChromeBuildPendingClear() {
        if (!this.compactChromeBuildSettleTimer)
            return;

        clearTimeout(this.compactChromeBuildSettleTimer);
        this.compactChromeBuildSettleTimer = null;
    }

    clearCompactChromeStatusHold() {
        if (this.compactChromeStatusHoldTimer) {
            clearTimeout(this.compactChromeStatusHoldTimer);
            this.compactChromeStatusHoldTimer = null;
        }
        this.compactChromeStatusHold = false;
        this.compactChromeStatusHoldUntil = 0;
    }

    beginCompactChromeStatusHold(delayMs = 2600) {
        const safeDelay = Math.max(1200, Math.round(Number(delayMs || 0) || 0));
        const nextUntil = Date.now() + safeDelay;
        this.compactChromeStatusHoldUntil = Math.max(this.compactChromeStatusHoldUntil || 0, nextUntil);
        this.compactChromeStatusHold = true;
        if (this.compactChromeStatusHoldTimer)
            clearTimeout(this.compactChromeStatusHoldTimer);
        const waitMs = Math.max(1200, this.compactChromeStatusHoldUntil - Date.now());
        this.compactChromeStatusHoldTimer = setTimeout(() => {
            this.compactChromeStatusHoldTimer = null;
            this.compactChromeStatusHold = false;
            this.compactChromeStatusHoldUntil = 0;
        }, waitMs);
    }

    touchCompactChromeBuildActivity() {
        this.compactChromeBuildLastActivityAt = Date.now();
        if (this.compactChromeStatusHold)
            this.beginCompactChromeStatusHold(2600);
    }

    scheduleCompactChromeBuildPendingClear(delayMs = 420) {
        this.cancelCompactChromeBuildPendingClear();
        const quietWindowMs = 900;
        this.compactChromeBuildSettleTimer = setTimeout(() => {
            this.compactChromeBuildSettleTimer = null;
            const elapsedSinceActivity = Math.max(0, Date.now() - (this.compactChromeBuildLastActivityAt || 0));
            const hasQueuedWork = !!(
                this.layoutRefreshing
                || this.viewportRefreshFrame
                || this.pagedViewportFrame
                || this.pagedBuildInProgress
                || this.pagedBuildNeedsRefresh
                || this.compactChromeAwaitingCalibration
                || this.bottomClipCalibrationPending
                || this.bottomCalibrationFrame
                || this.bottomCalibrationTimer
            );
            if (hasQueuedWork || elapsedSinceActivity < quietWindowMs) {
                const nextDelay = Math.max(delayMs, quietWindowMs - elapsedSinceActivity, 140);
                this.scheduleCompactChromeBuildPendingClear(nextDelay);
                return;
            }
            this.compactChromePagedBuildPending = false;
            this.compactChromeAwaitingCalibration = false;
            this.compactChromeInitialTotalPages = 0;
            this.compactChromeLatestTotalPages = 0;
            this.compactChromeBuildLastActivityAt = 0;
            this.clearCompactChromeStatusHold();
        }, Math.max(120, Math.round(Number(delayMs || 0) || 0)));
    }

    noteCompactChromeTotalPages() {
        if (!this.compactChromePagedBuildPending || !this.isPagedMode)
            return;

        const total = Math.max(1, Number(this.totalPages || 1) || 1);
        if (!this.compactChromeInitialTotalPages)
            this.compactChromeInitialTotalPages = total;
        this.compactChromeLatestTotalPages = total;

        if (total !== this.compactChromeInitialTotalPages) {
            this.compactChromeAwaitingCalibration = false;
            this.touchCompactChromeBuildActivity();
            this.scheduleCompactChromeBuildPendingClear(540);
        }
    }

    captureStableReaderStatus(force = false) {
        if (this.isPagedBuildPending || (!force && this.stableReaderStatus.ready && this.layoutRefreshing))
            return;

        const pageMeta = this.showPagedPageCounter ? `${this.currentPage}/${this.totalPages}` : '';
        const sectionMeta = (this.isCompactLayout ? '' : this.currentSectionTitle);
        this.stableReaderStatus = {
            ready: true,
            progressPercent: this.progressPercent,
            currentPage: this.currentPage,
            totalPages: this.totalPages,
            pageMeta,
            sectionMeta,
        };
    }

    beginLayoutRefresh(reason = 'default') {
        if (this.layoutRefreshTimer) {
            clearTimeout(this.layoutRefreshTimer);
            this.layoutRefreshTimer = null;
        }
        this.captureStableReaderStatus();
        this.layoutRefreshStartedAt = Date.now();
        this.layoutRefreshReason = String(reason || 'default');
        this.layoutRefreshing = true;
    }

    runAfterLayoutRefreshPaint(callback = () => {}) {
        this.$nextTick(() => {
            setTimeout(() => {
                let finished = false;
                let fallbackTimer = 0;
                const finish = () => {
                    if (finished)
                        return;
                    finished = true;
                    if (fallbackTimer) {
                        clearTimeout(fallbackTimer);
                        fallbackTimer = 0;
                    }
                    callback();
                };

                fallbackTimer = setTimeout(finish, (this.readerDebugEnabled ? 34 : 68));
                requestAnimationFrame(() => {
                    requestAnimationFrame(finish);
                });
            }, 0);
        });
    }

    afterLayoutRefreshPaint() {
        return new Promise((resolve) => {
            this.runAfterLayoutRefreshPaint(resolve);
        });
    }

    waitForAnimationFrames(count = 2) {
        const frames = Math.max(1, Math.round(Number(count || 0) || 0));
        return new Promise((resolve) => {
            const step = (remaining) => {
                if (remaining <= 0) {
                    resolve();
                    return;
                }

                let finished = false;
                let fallbackTimer = 0;
                const next = () => {
                    if (finished)
                        return;
                    finished = true;
                    if (fallbackTimer) {
                        clearTimeout(fallbackTimer);
                        fallbackTimer = 0;
                    }
                    step(remaining - 1);
                };

                fallbackTimer = setTimeout(next, (this.readerDebugEnabled ? 24 : 34));
                requestAnimationFrame(next);
            };
            step(frames);
        });
    }

    getPagedStageRect() {
        const stage = (this.$refs ? this.$refs.pageStage : null);
        if (!stage || typeof stage.getBoundingClientRect !== 'function')
            return {width: 0, height: 0};

        const rect = stage.getBoundingClientRect();
        return {
            width: Math.max(0, Math.round(rect.width || stage.clientWidth || 0)),
            height: Math.max(0, Math.round(rect.height || stage.clientHeight || 0)),
        };
    }

    syncMeasureHostToStage() {
        const measureHost = (this.$refs ? this.$refs.pageMeasure : null);
        const stageRect = this.getPagedStageRect();
        if (!measureHost || !stageRect.width || !stageRect.height)
            return stageRect;

        const measureWidth = Math.max(280, this.pageMeasureFrameWidth || stageRect.width);
        // Vue may still show the previous stage height while the viewport
        // preferences already describe the new layout (initial load/fullscreen).
        // Width and height must both use that same canonical layout.
        const measureHeight = Math.max(1, Number(this.pageMinHeight || stageRect.height) || stageRect.height);
        measureHost.style.width = `${measureWidth}px`;
        measureHost.style.maxWidth = `${measureWidth}px`;
        measureHost.style.minWidth = `${measureWidth}px`;
        measureHost.style.height = `${measureHeight}px`;
        measureHost.style.minHeight = `${measureHeight}px`;
        return Object.assign({}, stageRect, {height: measureHeight, measureWidth});
    }

    async waitForReaderFontsReady(timeoutMs = 1800) {
        if (typeof document === 'undefined' || !document.fonts || !document.fonts.ready)
            return;

        let timeoutId = 0;
        try {
            await Promise.race([
                document.fonts.ready,
                new Promise(resolve => {
                    timeoutId = setTimeout(resolve, Math.max(120, Math.round(Number(timeoutMs || 0) || 0)));
                }),
            ]);
        } catch (e) {
            // Font loading failures should not block reading.
        } finally {
            if (timeoutId)
                clearTimeout(timeoutId);
        }

        await this.waitForAnimationFrames(1);
    }

    async waitForStablePagedStage(requiredStableFrames = 2, timeoutMs = 480) {
        if (!this.isPagedMode)
            return {width: 0, height: 0};

        await this.waitForReaderFontsReady();

        const startedAt = Date.now();
        let stableFrames = 0;
        let lastKey = '';
        let lastRect = {width: 0, height: 0};

        while ((Date.now() - startedAt) < timeoutMs) {
            await this.waitForAnimationFrames(1);
            this.measureScrollerViewport();
            await this.$nextTick();

            lastRect = this.syncMeasureHostToStage();
            const nextKey = `${lastRect.width}x${lastRect.height}`;
            if (lastRect.width > 0 && lastRect.height > 0) {
                stableFrames = (nextKey === lastKey ? stableFrames + 1 : 1);
                lastKey = nextKey;
                if (stableFrames >= Math.max(1, requiredStableFrames))
                    return lastRect;
            }
        }

        return lastRect;
    }

    endLayoutRefresh(delayMs = 180) {
        if (this.layoutRefreshTimer)
            clearTimeout(this.layoutRefreshTimer);

        const elapsed = Math.max(0, Date.now() - (this.layoutRefreshStartedAt || 0));
        const minVisibleMs = 260;
        const waitMs = Math.max(delayMs, minVisibleMs - elapsed);
        this.layoutRefreshTimer = setTimeout(() => {
            this.layoutRefreshTimer = null;
            this.layoutRefreshing = false;
            this.layoutRefreshReason = '';
            this.captureStableReaderStatus(true);
            if (this.isPagedMode && this.bottomClipCalibrationPending)
                this.scheduleBottomClipCalibration();
        }, Math.max(0, waitMs));
    }

    scheduleImageLayoutRefresh() {
        if (typeof window === 'undefined')
            return;

        if (this.isCompactLayout && this.isPagedMode && this.pagedPages.length) {
            this.requestBottomClipCalibration();
            this.scheduleBottomClipCalibration();
            return;
        }

        this.beginLayoutRefresh();
        this.requestBottomClipCalibration();
        if (this.imageLayoutFrame)
            cancelAnimationFrame(this.imageLayoutFrame);

        this.imageLayoutFrame = requestAnimationFrame(() => {
            this.imageLayoutFrame = 0;
            this.runAfterLayoutRefreshPaint(() => {
                this.updateScrollerViewport();
                this.endLayoutRefresh(160);
            });
        });
    }

    async loadCoverIntrinsicSize(src = '') {
        const requestId = ++this.coverIntrinsicLoadId;
        const safeSrc = String(src || '').trim();
        const fallback = safeSrc
            ? {width: 140, height: 210}
            : {width: 0, height: 0};
        this.coverIntrinsicWidth = fallback.width;
        this.coverIntrinsicHeight = fallback.height;
        if (!safeSrc || typeof Image === 'undefined')
            return;

        const measured = await new Promise((resolve) => {
            const image = new Image();
            let settled = false;
            let timer = null;
            const cleanup = () => {
                clearTimeout(timer);
                image.removeEventListener('load', onLoad);
                image.removeEventListener('error', onError);
            };
            const finish = (size) => {
                if (settled)
                    return;
                settled = true;
                cleanup();
                resolve(size);
            };
            const onLoad = () => {
                const width = Math.round(Number(image.naturalWidth || 0) || 0);
                const height = Math.round(Number(image.naturalHeight || 0) || 0);
                finish(width > 0 && height > 0 ? {width, height} : fallback);
            };
            const onError = () => finish(fallback);

            image.addEventListener('load', onLoad);
            image.addEventListener('error', onError);
            timer = setTimeout(() => finish(fallback), 3000);
            image.src = safeSrc;
            if (image.complete)
                queueMicrotask(image.naturalWidth > 0 ? onLoad : onError);
        });

        if (
            requestId !== this.coverIntrinsicLoadId
            || safeSrc !== String(this.coverSrc || '').trim()
        )
            return;

        this.coverIntrinsicWidth = measured.width;
        this.coverIntrinsicHeight = measured.height;
    }

    scheduleBottomClipCalibrationRetry(delayMs = 220) {
        if (this.bottomCalibrationTimer)
            clearTimeout(this.bottomCalibrationTimer);
        this.bottomClipCalibrationPending = true;
        this.bottomCalibrationTimer = setTimeout(() => {
            this.bottomCalibrationTimer = null;
            this.scheduleBottomClipCalibration();
        }, Math.max(80, Math.round(Number(delayMs || 0) || 0)));
    }

    getBottomClipCalibrationQuietDelayMs() {
        const quietWindowMs = Math.max(320, this.pageAnimationDurationMs + 60);
        const lastLayoutActivityAt = Math.max(
            Number(this.bottomClipGeometryChangedAt || 0) || 0,
            Number(this.bottomClipViewportActivityAt || 0) || 0,
            Number(this.bottomClipPageActivityAt || 0) || 0,
            Number(this.pagedCommittedCalibrationAt || 0) || 0,
        );
        if (!lastLayoutActivityAt)
            return 0;

        return Math.max(0, quietWindowMs - Math.max(0, Date.now() - lastLayoutActivityAt));
    }

    scheduleBottomClipCalibration() {
        if (!this.isPagedMode || typeof window === 'undefined')
            return;

        if (this.bottomCalibrationTimer) {
            clearTimeout(this.bottomCalibrationTimer);
            this.bottomCalibrationTimer = null;
        }
        const quietDelayMs = this.getBottomClipCalibrationQuietDelayMs();
        if (quietDelayMs > 0) {
            this.scheduleBottomClipCalibrationRetry(quietDelayMs);
            return;
        }

        this.bottomClipCalibrationPending = false;
        if (this.compactChromePagedBuildPending) {
            this.compactChromeAwaitingCalibration = true;
            this.touchCompactChromeBuildActivity();
            this.beginCompactChromeStatusHold(4200);
        }
        if (this.bottomCalibrationFrame)
            cancelAnimationFrame(this.bottomCalibrationFrame);

        this.bottomCalibrationFrame = requestAnimationFrame(() => {
            this.bottomCalibrationFrame = requestAnimationFrame(() => {
                this.bottomCalibrationFrame = 0;
                this.calibrateDynamicBottomClipCompensation();
            });
        });
    }

    measureLivePageContentBottom(sheet, html) {
        if (!sheet || !html || typeof window === 'undefined')
            return null;

        const sheetRect = sheet.getBoundingClientRect();
        const sheetStyle = window.getComputedStyle(sheet);
        const paddingBottom = parseFloat(sheetStyle.paddingBottom || '0') || 0;
        const safeBottom = sheetRect.bottom - paddingBottom - 2;

        let maxBottom = -Infinity;

        const walker = document.createTreeWalker(
            html,
            NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
            {
                acceptNode: (node) => {
                    if (node.nodeType === Node.TEXT_NODE)
                        return (String(node.nodeValue || '').trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT);
                    return NodeFilter.FILTER_ACCEPT;
                },
            },
        );

        let current = walker.currentNode;
        while (current) {
            let rects = [];
            if (current.nodeType === Node.TEXT_NODE) {
                const range = document.createRange();
                range.selectNodeContents(current);
                rects = Array.from(range.getClientRects());
                if (typeof range.detach === 'function')
                    range.detach();
            } else if (typeof current.getClientRects === 'function') {
                rects = Array.from(current.getClientRects());
            }

            for (const rect of rects) {
                if (!rect || rect.height <= 0)
                    continue;
                maxBottom = Math.max(maxBottom, rect.bottom);
            }

            current = walker.nextNode();
        }

        if (!Number.isFinite(maxBottom))
            maxBottom = sheetRect.top;

        return {
            sheetRect,
            safeBottom,
            textBottom: maxBottom,
            overflow: Math.ceil(maxBottom - safeBottom),
        };
    }

    getActiveLivePagedSheet() {
        const readerBody = (this.$refs ? this.$refs.readerBody : null);
        if (!readerBody || typeof window === 'undefined')
            return null;

        const liveSheets = Array.from(readerBody.querySelectorAll('.reader-page-sheet--live'));
        if (!liveSheets.length)
            return null;

        const currentIndex = String(this.currentPageIndex);
        const matchingSheets = liveSheets.filter((sheet) => String(sheet.dataset.pageIndex || '') === currentIndex);
        const candidates = (matchingSheets.length ? matchingSheets : liveSheets);

        let bestSheet = null;
        let bestScore = -Infinity;

        for (const sheet of candidates) {
            const rect = (typeof sheet.getBoundingClientRect === 'function' ? sheet.getBoundingClientRect() : null);
            if (!rect || rect.width <= 0 || rect.height <= 0)
                continue;

            const style = window.getComputedStyle(sheet);
            if (style.display === 'none' || style.visibility === 'hidden')
                continue;

            const opacity = Math.max(0, Math.min(1, parseFloat(style.opacity || '1') || 0));
            const visibleWidth = Math.max(0, Math.min(rect.right, window.innerWidth || rect.right) - Math.max(rect.left, 0));
            const visibleHeight = Math.max(0, Math.min(rect.bottom, window.innerHeight || rect.bottom) - Math.max(rect.top, 0));
            const visibleArea = visibleWidth * visibleHeight;
            const score = visibleArea * Math.max(0.15, opacity);

            if (score > bestScore) {
                bestScore = score;
                bestSheet = sheet;
            }
        }

        return (bestSheet || candidates[0] || null);
    }

    getPagedAnchorSheet(sheet = null) {
        if (!sheet || typeof sheet.querySelectorAll !== 'function' || typeof window === 'undefined')
            return sheet || null;
        if (!this.isDualPagedSpread)
            return sheet;

        const columns = Array.from(sheet.querySelectorAll('.reader-page-column-sheet:not(.reader-page-column-sheet--empty)'));
        if (!columns.length)
            return sheet;

        let bestColumn = null;
        let bestTop = Infinity;
        let bestLeft = Infinity;

        for (const column of columns) {
            if (!column || typeof column.getBoundingClientRect !== 'function')
                continue;

            const rect = column.getBoundingClientRect();
            if (!rect || rect.width <= 0 || rect.height <= 0)
                continue;

            const style = window.getComputedStyle(column);
            if (style.display === 'none' || style.visibility === 'hidden')
                continue;

            const top = Math.round(rect.top);
            const left = Math.round(rect.left);
            if (top < bestTop || (top === bestTop && left < bestLeft)) {
                bestColumn = column;
                bestTop = top;
                bestLeft = left;
            }
        }

        return bestColumn || columns[0] || sheet;
    }

    getPagedAnchorPageIndex() {
        const rawIndex = Math.max(0, Math.min(this.totalPagedLogicalPages - 1, Math.round(Number(this.currentPageIndex || 0) || 0)));
        return rawIndex;
    }

    completeCompactChromeCalibration() {
        this.compactChromeAwaitingCalibration = false;
        if (!this.compactChromePagedBuildPending)
            return;

        this.touchCompactChromeBuildActivity();
        this.scheduleCompactChromeBuildPendingClear(720);
    }

    calibrateDynamicBottomClipCompensation() {
        if (!this.isPagedMode || typeof window === 'undefined' || typeof document === 'undefined') {
            this.resetBottomClipCalibrationSample();
            this.completeCompactChromeCalibration();
            return;
        }
        if (
            this.loading
            || this.bookPreparing
            || this.controlsOpen
            || this.pagedBuildInProgress
            || this.pagedViewportBuildQueued
            || this.viewportRefreshFrame
        ) {
            this.resetBottomClipCalibrationSample();
            this.bottomClipCalibrationPending = true;
            return;
        }
        if (this.layoutRefreshing) {
            this.resetBottomClipCalibrationSample();
            this.bottomClipCalibrationPending = true;
            if (this.bottomCalibrationFrame)
                cancelAnimationFrame(this.bottomCalibrationFrame);
            this.bottomCalibrationFrame = requestAnimationFrame(() => {
                this.bottomCalibrationFrame = 0;
                this.scheduleBottomClipCalibration();
            });
            return;
        }
        const quietDelayMs = this.getBottomClipCalibrationQuietDelayMs();
        if (quietDelayMs > 0) {
            this.resetBottomClipCalibrationSample();
            this.scheduleBottomClipCalibrationRetry(quietDelayMs);
            return;
        }

        const geometryKey = this.getBottomClipCompensationGeometryKey();
        if (!geometryKey) {
            this.resetBottomClipCalibrationSample();
            this.completeCompactChromeCalibration();
            return;
        }
        if (this.syncBottomClipCompensationGeometry()) {
            this.bottomClipCalibrationPending = true;
            this.updateScrollerViewport();
            return;
        }
        const currentLayoutSignature = this.getPagedLayoutSignature();
        if (
            !this.pagedPages.length
            || !this.pagedLayoutSignature
            || currentLayoutSignature !== this.pagedLayoutSignature
            || geometryKey !== this.pagedCommittedCalibrationKey
        ) {
            this.resetBottomClipCalibrationSample();
            this.bottomClipCalibrationPending = true;
            this.updateScrollerViewport();
            return;
        }

        const sheet = this.getActiveLivePagedSheet();
        const html = (sheet ? sheet.querySelector('.reader-html') : null);
        if (!sheet || !html || typeof document.createRange !== 'function') {
            this.resetBottomClipCalibrationSample();
            this.completeCompactChromeCalibration();
            return;
        }

        const metrics = this.measureLivePageContentBottom(sheet, html);
        if (!metrics) {
            this.resetBottomClipCalibrationSample();
            this.completeCompactChromeCalibration();
            return;
        }

        this.readerDebug = Object.assign({}, this.readerDebug, {
            liveSheetHeight: Math.round(metrics.sheetRect.height),
            liveSafeBottom: Math.round(metrics.safeBottom),
            liveTextBottom: Math.round(metrics.textBottom),
            liveOverflowPx: Math.round(metrics.overflow),
        });

        if (!this.isCompactLayout) {
            this.bottomClipCompensationPendingKey = '';
            this.rememberBottomClipCompensation(geometryKey, this.currentDynamicBottomClipCompensation);
            this.bottomClipCalibrationAttemptsByGeometry.delete(geometryKey);
            this.resetBottomClipCalibrationSample();
            this.completeCompactChromeCalibration();
            return;
        }

        const overflow = metrics.overflow;
        const currentDynamic = this.currentDynamicBottomClipCompensation;
        const fontSize = Math.max(14, Number(this.activePreferences.fontSize || 18) || 18);
        const lineHeight = Math.max(1.15, Number(this.activePreferences.lineHeight || 1.7) || 1.7);
        const linePx = Math.max(18, Math.round(fontSize * lineHeight));
        const increaseTolerance = Math.max(6, Math.round(linePx * 0.22));
        const configuredMaxDynamicCompensation = Math.max(
            linePx * 2,
            Math.round(linePx * (this.isCompactLayout ? 3.8 : 4.6)),
        );
        const measuredAvailableHeight = Math.max(0, Number(this.readerDebug.measureAvailableHeight || 0) || 0);
        const appliedDynamicCompensation = Math.max(0, Number(this.readerDebug.totalBottomClipCompensation || 0) || 0);
        const rawMeasureHeight = measuredAvailableHeight + appliedDynamicCompensation;
        const maxDynamicCompensation = Math.min(
            configuredMaxDynamicCompensation,
            (rawMeasureHeight > 0 ? Math.max(0, rawMeasureHeight - 1) : configuredMaxDynamicCompensation),
        );

        if (currentDynamic > maxDynamicCompensation) {
            this.setCurrentDynamicBottomClipCompensation(maxDynamicCompensation);
            this.bottomClipCompensationPendingKey = geometryKey;
            this.resetBottomClipCalibrationSample();
            this.reflowReaderLayout();
            return;
        }

        if (overflow > increaseTolerance && overflow <= 160) {
            const sampleKey = [geometryKey, this.pagedLayoutSignature, this.currentPageIndex].join('|');
            const sampleTolerance = Math.max(4, Math.round(linePx * 0.18));
            const matchingSample = !!(
                sampleKey === this.bottomClipCalibrationSampleKey
                && this.bottomClipCalibrationSampleGeneration === this.pagedCommittedCalibrationGeneration
                && Math.abs(overflow - this.bottomClipCalibrationSampleOverflow) <= sampleTolerance
            );
            if (matchingSample)
                this.bottomClipCalibrationSampleCount += 1;
            else {
                this.bottomClipCalibrationSampleKey = sampleKey;
                this.bottomClipCalibrationSampleCount = 1;
                this.bottomClipCalibrationSampleGeneration = this.pagedCommittedCalibrationGeneration;
            }
            this.bottomClipCalibrationSampleOverflow = overflow;
            if (this.bottomClipCalibrationSampleCount < 2) {
                this.scheduleBottomClipCalibrationRetry(180);
                return;
            }

            this.resetBottomClipCalibrationSample();
            const attempts = Math.max(0, Number(this.bottomClipCalibrationAttemptsByGeometry.get(geometryKey) || 0) || 0);
            if (attempts >= 3) {
                this.bottomClipCompensationPendingKey = '';
                this.rememberBottomClipCompensation(geometryKey, currentDynamic);
                this.bottomClipCalibrationAttemptsByGeometry.delete(geometryKey);
                this.completeCompactChromeCalibration();
                return;
            }
            const nextValue = Math.min(maxDynamicCompensation, currentDynamic + overflow + 2);
            if (nextValue === currentDynamic) {
                this.bottomClipCompensationPendingKey = '';
                this.rememberBottomClipCompensation(geometryKey, currentDynamic);
                this.bottomClipCalibrationAttemptsByGeometry.delete(geometryKey);
                this.completeCompactChromeCalibration();
                return;
            }

            this.setCurrentDynamicBottomClipCompensation(nextValue);
            this.bottomClipCompensationPendingKey = geometryKey;
            this.bottomClipCalibrationAttemptsByGeometry.set(geometryKey, attempts + 1);
            this.reflowReaderLayout();
            return;
        }

        this.bottomClipCompensationPendingKey = '';
        this.rememberBottomClipCompensation(geometryKey, currentDynamic);
        this.bottomClipCalibrationAttemptsByGeometry.delete(geometryKey);
        this.resetBottomClipCalibrationSample();
        this.completeCompactChromeCalibration();
    }

    bindReaderLinkDelegation() {
        const page = this.$refs && this.$refs.page;
        if (!page || this._delegatedReaderPage === page)
            return;
        this.unbindReaderLinkDelegation();
        this._delegatedReaderPage = page;
        this._handleDelegatedReaderClick = (event) => {
            const target = event.target && event.target.closest
                ? event.target.closest('a[href], .reader-note-link')
                : null;
            if (!target || !page.contains(target) || target.closest('.reader-annotation-html'))
                return;
            if (!this.getReaderLinkTarget(target))
                return;
            event.preventDefault();
            event.stopPropagation();
            this.followReaderLink(target);
        };
        page.addEventListener('click', this._handleDelegatedReaderClick);
    }

    unbindReaderLinkDelegation() {
        if (this._delegatedReaderPage && this._handleDelegatedReaderClick) {
            this._delegatedReaderPage.removeEventListener('click', this._handleDelegatedReaderClick);
        }
        this._delegatedReaderPage = null;
        this._handleDelegatedReaderClick = null;
    }

    setDialogAnnotation(element) {
        // QDialog renders this slot outside the page and can update without
        // triggering the reader's updated hook.
        if (this._dialogAnnotation === element) return;
        this._dialogAnnotation = element;
        if (this.readerActive) this.scheduleBindReaderImageListeners();
    }

    scheduleBindReaderImageListeners() {
        if (this.bindImageListenersFrame || typeof requestAnimationFrame !== 'function')
            return;
        this.bindImageListenersFrame = requestAnimationFrame(() => {
            this.bindImageListenersFrame = 0;
            this.bindReaderImageListeners();
        });
    }

    bindReaderImageListeners() {
        if (typeof window === 'undefined' || !this.$refs || !this.$refs.page)
            return;

        if (this.readerActive) this._lazyImages?.sync(this.$refs.page, this._dialogAnnotation,
            this.footnotePopup.visible ? this.$refs.footnote?.$el : null);
        const images = this.$refs.page.getElementsByTagName('img');
        for (let i = 0; i < images.length; i++) {
            const img = images[i];
            if (this.boundReaderImages.has(img) || img.closest('.reader-annotation-html'))
                continue;

            this.boundReaderImages.add(img);
            if (img.complete || img.hasAttribute('data-reader-image-sized')
                || (this.isPagedMode && img.hasAttribute('data-reader-image-pending')))
                continue;

            const handleImageReady = () => {
                this.scheduleImageLayoutRefresh();
            };

            img.addEventListener('load', handleImageReady, {once: true});
            img.addEventListener('error', handleImageReady, {once: true});
        }
    }

    escapeRegExp(value = '') {
        return readerTextUtils.escapeRegExp(value);
    }

    stripHtml(html = '') {
        return readerTextUtils.stripHtml(html);
    }

    getReaderDocumentSearchText() {
        return this.documentSearchText?.get() ?? '';
    }

    isBlankPagedPageUnits(units = []) {
        return readerPaginationUtils.isBlankPagedPageUnits(units);
    }

    highlightHtmlMatches(html = '', query = '') {
        return readerSearchUtils.highlightHtmlMatches(html, query);
    }

    clearSearchInputTimer() {
        if (this.searchInputTimer !== null) {
            clearTimeout(this.searchInputTimer);
            this.searchInputTimer = null;
        }
    }

    rebuildSearchResults(resetIndex = false) {
        const query = String(this.searchQuery || '').trim().toLowerCase();
        if (!query || !this.isPagedMode || !this.pagedPages.length) {
            this.searchResults = [];
            this.currentSearchResultIndex = -1;
            return;
        }

        const results = readerSearchUtils.findPagedSearchMatches(this.pagedPages, query);
        this.searchResults = results;
        if (!results.length) {
            this.currentSearchResultIndex = -1;
            return;
        }

        if (resetIndex || this.currentSearchResultIndex < 0 || this.currentSearchResultIndex >= results.length) {
            const nearestIndex = results.findIndex((item) => item.pageIndex >= this.currentPageIndex);
            this.currentSearchResultIndex = (nearestIndex >= 0 ? nearestIndex : 0);
            return;
        }

        const activePageIndex = (this.searchResults[this.currentSearchResultIndex] || {}).pageIndex;
        const nextCurrentIndex = results.findIndex((item) => item.pageIndex === activePageIndex);
        this.currentSearchResultIndex = (nextCurrentIndex >= 0 ? nextCurrentIndex : 0);
    }

    runSearchInputNow() {
        this.clearSearchInputTimer();
        this.rebuildSearchResults(true);
        if (this.hasSearchResults)
            this.goToSearchResult(this.currentSearchResultIndex, false);
    }

    handleSearchInput(value) {
        if (value === null)
            this.searchQuery = '';
        this.clearSearchInputTimer();
        if (!String(this.searchQuery || '').trim()) {
            this.runSearchInputNow();
            return;
        }
        this.searchInputTimer = setTimeout(() => {
            this.searchInputTimer = null;
            this.runSearchInputNow();
        }, 180);
    }

    handleSearchEnter() {
        if (this.searchInputTimer !== null) {
            this.runSearchInputNow();
            return;
        }
        this.jumpToNextSearchResult();
    }

    goToSearchResult(index = 0, save = true) {
        if (!this.hasSearchResults)
            return;

        const safeIndex = Math.max(0, Math.min(this.searchResults.length - 1, index));
        this.currentSearchResultIndex = safeIndex;
        const result = this.searchResults[safeIndex];
        if (!result)
            return;

        this.setCurrentPagedPage(result.pageIndex, save);
    }

    jumpToNextSearchResult() {
        if (this.searchInputTimer !== null) {
            this.runSearchInputNow();
            return;
        }
        if (!this.hasSearchResults)
            return;

        const nextIndex = (this.currentSearchResultIndex + 1) % this.searchResults.length;
        this.goToSearchResult(nextIndex, true);
    }

    jumpToPrevSearchResult() {
        if (this.searchInputTimer !== null) {
            this.runSearchInputNow();
            return;
        }
        if (!this.hasSearchResults)
            return;

        const nextIndex = (this.currentSearchResultIndex <= 0 ? this.searchResults.length - 1 : this.currentSearchResultIndex - 1);
        this.goToSearchResult(nextIndex, true);
    }

    cloneReaderReflowAnchor(anchor = null) {
        if (!anchor || typeof anchor !== 'object')
            return null;

        return Object.assign({}, anchor);
    }

    rememberStableReaderReflowAnchor(anchor = null) {
        const safeAnchor = this.cloneReaderReflowAnchor(anchor);
        if (!safeAnchor || !String(safeAnchor.textSnippet || '').trim())
            return;

        this.stableReaderReflowAnchor = safeAnchor;
    }

    clearPendingReaderNavigationRestore({clearNoteReturn = false} = {}) {
        this.pendingStreamPage = null;
        this.pendingReflowAnchor = null;
        this.stableReaderReflowAnchor = null;
        this.reflowPageStartOverride = null;
        this.pendingReaderAnchorJump = null;
        this.restorePending = false;
        this.restoreFromSavedProgress = false;
        if (this.restoreProgressFrame && typeof cancelAnimationFrame === 'function')
            cancelAnimationFrame(this.restoreProgressFrame);
        this.restoreProgressFrame = 0;
        this.clearReaderReflowAnchorHighlight();
        if (clearNoteReturn)
            this.readerNoteReturnPoint = null;
    }

    capturePendingReflowAnchor(force = false, {preferStable = false} = {}) {
        if (!this.bookUid)
            return null;
        if (!force && this.pendingReflowAnchor)
            return this.pendingReflowAnchor;

        const anchor = this.captureReaderReflowAnchor();
        if (anchor) {
            this.pendingReflowAnchor = anchor;
            this.rememberStableReaderReflowAnchor(anchor);
            return this.pendingReflowAnchor;
        }
        if (!force && preferStable && this.stableReaderReflowAnchor) {
            this.pendingReflowAnchor = this.cloneReaderReflowAnchor(this.stableReaderReflowAnchor);
            return this.pendingReflowAnchor;
        }
        return this.pendingReflowAnchor;
    }

    captureReaderReflowAnchor() {
        if (this.isPagedMode)
            return this.capturePagedReflowAnchor();

        return this.captureScrollReflowAnchor();
    }

    capturePagedReflowAnchor() {
        const pageIndex = this.getPagedAnchorPageIndex();
        const page = this.pagedPages[pageIndex] || null;
        const anchor = {
            mode: 'paged',
            pageIndex,
            spreadMode: this.isDualPagedSpread ? 'dual' : 'single',
            sectionId: String((page && page.sectionId) || this.currentSectionId || '').trim(),
        };
        // A layout change can place the reading position inside a larger page.
        // Keep that position across reflows until the reader navigates again.
        const restored = this.reflowPageStartOverride;
        if (restored && restored.pageIndex === pageIndex)
            return {...restored, ...anchor};

        const sheet = this.getActiveLivePagedSheet();
        const anchorSheet = this.getPagedAnchorSheet(sheet);
        const contentRoot = anchorSheet?.querySelector('.reader-page-layout > .reader-page-content')
            || anchorSheet?.querySelector('.reader-page-content, .reader-html') || null;
        const caretAnchor = this.captureTopLeftReaderTextAnchor(contentRoot);
        const focusNode = this.findTopLeftReaderContentNode(contentRoot);
        const focusId = caretAnchor.id || this.getReaderNodeAnchorId(focusNode);
        const focusText = caretAnchor.textSnippet
            || this.getReaderNodeTextSnippet(focusNode)
            || this.getReaderNodeImageAnchor(focusNode)
            || this.getPagedVisibleTextSnippet(anchorSheet)
            || this.getPagedVisibleImageAnchor(anchorSheet);
        const textOffset = Number(caretAnchor.textOffset) >= 0
            ? caretAnchor.textOffset
            : this.getPagedTextOffsetForSnippet(focusText, pageIndex);

        return {
            ...anchor,
            id: focusId,
            textSnippet: focusText,
            textOffset,
        };
    }

    captureTopLeftReaderTextAnchor(root = null) {
        if (!root || typeof document === 'undefined' || typeof window === 'undefined' || typeof document.createRange !== 'function')
            return {};

        const textPosition = this.findTopLeftReaderTextPosition(root);
        if (!textPosition || !textPosition.node)
            return {};

        const textSnippet = this.getReaderTextSnippetFromPosition(root, textPosition.node, textPosition.offset);
        if (!textSnippet)
            return {};

        return {
            id: this.getReaderNodeAnchorId(textPosition.node.parentElement),
            textSnippet,
            textOffset: this.getPagedTextOffsetForSnippet(textSnippet, this.getPagedAnchorPageIndex()),
        };
    }

    findTopLeftReaderTextPosition(root = null) {
        return readerTextUtils.findTopLeftReaderTextPosition(root);
    }

    getReaderTextPositionFromPoint(x = 0, y = 0) {
        return readerTextUtils.getReaderTextPositionFromPoint(x, y);
    }

    getReaderTextSnippetFromPosition(root = null, node = null, offset = 0) {
        return readerTextUtils.getReaderTextSnippetFromPosition(root, node, offset);
    }

    captureScrollReflowAnchor() {
        const scroller = (this.$refs ? this.$refs.scroller : null);
        if (!scroller)
            return null;

        const contentRoot = scroller.querySelector('.reader-html');
        const focusNode = this.findTopLeftReaderContentNode(contentRoot);
        const focusId = this.getReaderNodeAnchorId(focusNode);
        const focusText = this.getReaderNodeTextSnippet(focusNode);

        return {
            mode: 'scroll',
            sectionId: String(this.currentSectionId || '').trim(),
            id: focusId,
            textSnippet: focusText,
            scrollTop: Math.max(0, Number(scroller.scrollTop || 0) || 0),
        };
    }

    findTopLeftReaderContentNode(root = null) {
        return readerTextUtils.findTopLeftReaderContentNode(root);
    }

    getReaderNodeAnchorId(node = null) {
        return readerTextUtils.getReaderNodeAnchorId(node);
    }

    getReaderNodeTextSnippet(node = null) {
        return readerTextUtils.getReaderNodeTextSnippet(node);
    }

    normalizeReaderImageAnchor(src = '') {
        return readerTextUtils.normalizeReaderImageAnchor(src);
    }

    getReaderNodeImageAnchor(node = null) {
        return readerTextUtils.getReaderNodeImageAnchor(node);
    }

    getPagedVisibleTextSnippet(sheet = null) {
        const pageIndex = this.getPagedAnchorPageIndex();
        const modelText = this.getPagedPageSearchText(pageIndex);

        if (sheet && typeof sheet.querySelector === 'function') {
            const anchorSheet = this.getPagedAnchorSheet(sheet);
            const contentRoots = Array.from(anchorSheet.querySelectorAll('.reader-html')).slice(0, 1);
            const text = this.normalizeReaderSearchText(contentRoots.map(node => (node && (node.innerText || node.textContent)) || '').filter(Boolean).join(' '));
            if (text && (text.length >= 24 || text.length >= modelText.length))
                return text.slice(0, 240);
        }

        if (!modelText)
            return '';

        return modelText.slice(0, 240);
    }

    getPagedVisibleImageAnchor(sheet = null) {
        if (!sheet || typeof sheet.querySelector !== 'function')
            return '';

        const anchorSheet = this.getPagedAnchorSheet(sheet);
        const image = anchorSheet.querySelector('.reader-html img, img');
        if (!image)
            return '';

        return this.getReaderNodeImageAnchor(image);
    }

    restorePendingReflowAnchor() {
        const anchor = this.pendingReflowAnchor;
        if (!anchor)
            return false;

        const restored = this.restoreReaderReflowAnchor(anchor);
        if (restored) {
            this.scheduleReaderReflowAnchorHighlight(anchor);
            this.pendingReflowAnchor = null;
        }
        return restored;
    }

    restoreReaderReflowAnchor(anchor = null) {
        if (!anchor)
            return false;

        if (anchor.mode === 'paged') {
            let pageIndex = this.findPagedPageIndexByReaderTextAnchor(anchor.textSnippet, anchor.textOffset, anchor.pageIndex);
            if (pageIndex < 0 && anchor.id)
                pageIndex = this.findPagedPageIndexByAnchor(anchor.id);
            if (pageIndex < 0 && anchor.sectionId)
                pageIndex = this.getPageIndexForSection(anchor.sectionId);
            if (pageIndex < 0)
                pageIndex = Math.max(0, Math.min(this.totalPagedLogicalPages - 1, Number(anchor.pageIndex || 0) || 0));

            if (anchor.spreadMode === 'dual' && this.isDualPagedSpread) {
                const rawIndex = Math.max(0, Math.min(this.totalPagedLogicalPages - 1, Math.round(Number(pageIndex || 0) || 0)));
                const previousIndex = this.currentPageIndex;
                this.pageTurnDirection = (rawIndex < this.currentPageIndex ? -1 : 1);
                this.currentPageIndex = rawIndex;
                if (rawIndex !== previousIndex) {
                    this.bottomClipPageActivityAt = Date.now();
                    this.resetBottomClipCalibrationSample();
                }
                this.setReflowPageStartOverride(rawIndex, anchor);
                this.syncPagedProgress(false);
            } else {
                this.setReflowPageStartOverride(pageIndex, anchor);
                this.setCurrentPagedPage(pageIndex, false);
            }
            return true;
        }

        const scroller = (this.$refs ? this.$refs.scroller : null);
        if (!scroller)
            return false;

        let target = null;
        if (anchor.id)
            target = scroller.querySelector(`#${this.escapeCssId(anchor.id)}`);
        if (!target && anchor.textSnippet)
            target = this.findReaderNodeByTextSnippet(scroller.querySelector('.reader-html'), anchor.textSnippet);

        if (target) {
            scroller.scrollTop = Math.max(0, target.offsetTop - 18);
            this.updateCurrentSectionFromScroll();
            return true;
        }

        if (anchor.sectionId) {
            target = scroller.querySelector(`#${this.escapeCssId(anchor.sectionId)}`);
            if (target) {
                scroller.scrollTop = Math.max(0, target.offsetTop - 18);
                this.updateCurrentSectionFromScroll();
                return true;
            }
        }

        scroller.scrollTop = Math.max(0, Number(anchor.scrollTop || 0) || 0);
        this.updateCurrentSectionFromScroll();
        return true;
    }

    setReflowPageStartOverride(pageIndex = -1, anchor = null) {
        const textSnippet = String(anchor?.textSnippet || '').trim();
        const textOffset = Number(anchor?.textOffset ?? -1);
        const id = String(anchor?.id || '').trim();
        if (!this.isPagedMode || Number(pageIndex) < 0 || (!textSnippet && !(textOffset >= 0) && !id)) {
            this.reflowPageStartOverride = null;
            return;
        }

        this.reflowPageStartOverride = {
            pageIndex: Math.max(0, Math.min(this.totalPagedLogicalPages - 1, Math.round(Number(pageIndex || 0) || 0))),
            textSnippet,
            textOffset,
            id,
        };
    }

    trimPagedPageHtmlBeforeSnippet(html = '', textSnippet = '') {
        return readerTextUtils.trimPagedPageHtmlBeforeSnippet(html, textSnippet);
    }

    findReaderTextPositionBySnippet(root = null, textSnippet = '') {
        return readerTextUtils.findReaderTextPositionBySnippet(root, textSnippet);
    }

    findReaderTextPositionByDocumentSnippet(root = null, textSnippet = '') {
        return readerTextUtils.findReaderTextPositionByDocumentSnippet(root, textSnippet);
    }

    mapNormalizedTextIndexToRawOffset(rawText = '', normalizedIndex = 0) {
        return readerTextUtils.mapNormalizedTextIndexToRawOffset(rawText, normalizedIndex);
    }

    trimReaderNodeTextBeforeSnippet(node = null, textSnippet = '') {
        return readerTextUtils.trimReaderNodeTextBeforeSnippet(node, textSnippet);
    }

    removeReaderContentBeforeNode(root = null, target = null) {
        return readerTextUtils.removeReaderContentBeforeNode(root, target);
    }

    async scheduleReaderReflowAnchorHighlight(anchor = null) {
        if (!anchor || typeof window === 'undefined')
            return;

        await this.$nextTick();
        for (let attempt = 0; attempt < 12; attempt += 1) {
            await this.waitForAnimationFrames(2);
            if (this.highlightReaderReflowAnchor(anchor))
                return;
            await new Promise(resolve => setTimeout(resolve, 180));
        }
    }

    highlightReaderReflowAnchor(anchor = null) {
        this.clearReaderReflowAnchorHighlight();
        if (!anchor || typeof document === 'undefined')
            return false;

        let target = null;
        if (anchor.mode === 'paged') {
            const sheet = this.getActiveLivePagedSheet();
            const anchorSheet = this.getPagedAnchorSheet(sheet);
            target = this.findReaderReflowHighlightTarget(anchorSheet, anchor);
        } else {
            const scroller = (this.$refs ? this.$refs.scroller : null);
            target = this.findReaderReflowHighlightTarget(scroller, anchor);
        }

        if (!target || !target.classList)
            return false;

        target.classList.add('reader-reflow-anchor-highlight');
        this.reflowAnchorHighlightTimer = setTimeout(() => {
            if (target && target.classList)
                target.classList.remove('reader-reflow-anchor-highlight');
            if (this.reflowAnchorHighlightTimer)
                this.reflowAnchorHighlightTimer = null;
        }, 4200);
        return true;
    }

    clearReaderReflowAnchorHighlight() {
        if (this.reflowAnchorHighlightTimer) {
            clearTimeout(this.reflowAnchorHighlightTimer);
            this.reflowAnchorHighlightTimer = null;
        }

        if (typeof document === 'undefined')
            return;

        document.querySelectorAll('.reader-reflow-anchor-highlight').forEach((node) => {
            if (node && node.classList)
                node.classList.remove('reader-reflow-anchor-highlight');
        });
    }

    findReaderReflowHighlightTarget(root = null, anchor = {}) {
        if (!root || typeof root.querySelector !== 'function')
            return null;

        let target = null;
        if (anchor.id)
            target = root.querySelector(`#${this.escapeCssId(anchor.id)}`);
        if (!target && anchor.textSnippet)
            target = this.findReaderNodeByTextSnippet(root.querySelector('.reader-html') || root, anchor.textSnippet);
        if (!target && anchor.textSnippet && String(anchor.textSnippet || '').startsWith('image:'))
            target = this.findReaderNodeByImageAnchor(root, anchor.textSnippet);
        if (!target && anchor.sectionId)
            target = root.querySelector(`#${this.escapeCssId(anchor.sectionId)}`);

        return target;
    }

    findReaderNodeByImageAnchor(root = null, imageAnchor = '') {
        return readerTextUtils.findReaderNodeByImageAnchor(root, imageAnchor);
    }

    reflowReaderLayout() {
        this.clearSpacingReflowTimer();
        this.readerSettingsReflowPending = false;
        this.pagedLayoutSignature = '';
        if (this.isPagedMode && this.isCompactLayout && this.compactChromeHidden) {
            this.compactChromePagedBuildPending = true;
            this.beginCompactChromeStatusHold(2600);
            this.touchCompactChromeBuildActivity();
        }
        this.capturePendingReflowAnchor(!this.pendingReflowAnchor);
        this.beginLayoutRefresh();
        this.restorePending = true;
        this.restoreFromSavedProgress = false;
        this.clearSnapTimer();
        this.requestBottomClipCalibration();
        this.runAfterLayoutRefreshPaint(() => {
            this.updateScrollerViewport();
            requestAnimationFrame(() => {
                this.restoreProgress();
                this.endLayoutRefresh(220);
            });
        });
    }

    requestReaderSettingsReflow({previewSpacing = false, immediate = false} = {}) {
        if (!this.bookUid) {
            this.readerSettingsReflowPending = false;
            return;
        }

        if (immediate || !this.controlsOpen) {
            this.reflowReaderLayout();
            return;
        }

        this.clearSpacingReflowTimer();
        this.readerSettingsReflowPending = true;
        this.capturePendingReflowAnchor(!this.pendingReflowAnchor);
        if (previewSpacing)
            this.applyLiveSpacingPreview();
    }

    applyPendingReaderSettingsReflow() {
        if (!this.readerSettingsReflowPending)
            return;

        this.reflowReaderLayout();
    }

    scheduleSpacingReflow() {
        this.clearSpacingReflowTimer();
        if (!this.bookUid || !this.isPagedMode)
            return;

        this.spacingReflowTimer = setTimeout(() => {
            this.spacingReflowTimer = null;
            this.reflowReaderLayout();
        }, 900);
    }

    applyLiveSpacingPreview() {
        if (!this.bookUid || !this.isPagedMode)
            return;

        this.capturePendingReflowAnchor();
    }

    clearSpacingReflowTimer() {
        if (this.spacingReflowTimer) {
            clearTimeout(this.spacingReflowTimer);
            this.spacingReflowTimer = null;
        }
    }

    showPagePaddingPreview(edge = '') {
        const safeEdge = ['top', 'bottom', 'left', 'right'].includes(edge) ? edge : '';
        if (!safeEdge)
            return;

        this.pagePaddingPreviewEdge = safeEdge;
        if (this.pagePaddingPreviewTimer)
            clearTimeout(this.pagePaddingPreviewTimer);
        this.pagePaddingPreviewTimer = setTimeout(() => {
            this.pagePaddingPreviewTimer = null;
            this.pagePaddingPreviewEdge = '';
        }, 1800);
    }

    clearSnapTimer() {
        if (this.snapTimer) {
            clearTimeout(this.snapTimer);
            this.snapTimer = null;
        }
    }

    applyVerticalSectionAlignment() {
        const readerBody = (this.$refs ? this.$refs.readerBody : null);
        if (!readerBody)
            return;

        if (this.isPagedMode)
            return;

        const sections = Array.from(readerBody.querySelectorAll('.reader-section-block'));
        if (!sections.length)
            return;

        for (const section of sections)
            section.style.marginTop = '';

        if (!this.isVerticalPaged)
            return;

        const pageSize = Math.max(1, this.scrollerViewportHeight || this.pageMinHeight || 1);
        if (pageSize <= 1)
            return;

        const baseSpacing = 18;
        for (let index = 1; index < sections.length; index += 1) {
            const section = sections[index];
            const offsetTop = section.offsetTop;
            const remainder = offsetTop % pageSize;
            const extraSpacing = (remainder <= 2 ? 0 : (pageSize - remainder));
            section.style.marginTop = `${baseSpacing + extraSpacing}px`;
        }
    }

    getDeepestLastElement(root) {
        if (!root || !root.lastElementChild)
            return null;

        let node = root.lastElementChild;
        while (node && node.lastElementChild)
            node = node.lastElementChild;
        return node || null;
    }

    measurePagedContentSize() {
        if (!this.$refs || !this.$refs.readerBody)
            return 0;

        const readerBody = this.$refs.readerBody;
        const scroller = (this.$refs ? this.$refs.scroller : null);
        const contentRoot = readerBody.querySelector('.reader-html') || readerBody;
        const style = window.getComputedStyle(readerBody);

        const blocks = [readerBody, contentRoot]
            .concat(Array.from(contentRoot.querySelectorAll('*')));
        const padBottom = parseFloat(style.paddingBottom || '0') || 0;
        const maxBottom = blocks.reduce((acc, node) => (
            Math.max(acc, (node.offsetTop || 0) + (node.offsetHeight || 0))
        ), 0);

        return Math.max(
            maxBottom + padBottom,
            contentRoot.scrollHeight || 0,
            readerBody.scrollHeight || 0,
            (scroller && scroller.scrollHeight) || 0,
        );
    }

    getPagedMeasureAvailableHeight(measureHost) {
        if (!measureHost || typeof window === 'undefined' || !window.getComputedStyle)
            return 0;

        const syncedStageRect = this.syncMeasureHostToStage();
        const measureHtml = measureHost.querySelector('.reader-html');
        const htmlRect = (measureHtml && typeof measureHtml.getBoundingClientRect === 'function'
            ? measureHtml.getBoundingClientRect()
            : {height: 0});
        const hostStyle = window.getComputedStyle(measureHost);
        const htmlStyle = (measureHtml ? window.getComputedStyle(measureHtml) : null);
        const hostRect = (typeof measureHost.getBoundingClientRect === 'function'
            ? measureHost.getBoundingClientRect()
            : {height: 0});
        const hostPaddingTop = parseFloat(hostStyle.paddingTop || '0') || 0;
        const hostPaddingBottom = parseFloat(hostStyle.paddingBottom || '0') || 0;
        const htmlPaddingTop = parseFloat((htmlStyle && htmlStyle.paddingTop) || '0') || 0;
        const htmlPaddingBottom = parseFloat((htmlStyle && htmlStyle.paddingBottom) || '0') || 0;
        const directHtmlHeight = Math.max(
            0,
            Math.round(Math.max(
                (measureHtml && measureHtml.clientHeight) || 0,
                htmlRect.height || 0,
            )),
        );
        const pageOuterHeight = Math.max(
            0,
            Math.round(Math.max(
                syncedStageRect.height || 0,
                hostRect.height || 0,
                this.pageMinHeight || 0,
                measureHost.clientHeight || 0,
            )),
        );
        const fallbackHeight = Math.max(0, Math.round(
            pageOuterHeight
            - hostPaddingTop
            - hostPaddingBottom
            - htmlPaddingTop
            - htmlPaddingBottom
        ));
        const rawAvailableHeight = (directHtmlHeight || fallbackHeight);
        const dynamicCompensation = Math.max(0, Math.round(Number(this.currentDynamicBottomClipCompensation || 0) || 0));
        const appliedDynamicCompensation = Math.min(
            dynamicCompensation,
            Math.max(0, rawAvailableHeight - 1),
        );
        const availableHeight = Math.max(0, rawAvailableHeight - appliedDynamicCompensation);

        this.readerDebug = Object.assign({}, this.readerDebug, {
            measureAvailableHeight: Math.round(availableHeight),
            baseBottomClipCompensation: 0,
            totalBottomClipCompensation: appliedDynamicCompensation,
            pagedContentSafetyInset: 0,
        });
        return availableHeight;
    }

    get pagedContentSafetyInset() {
        const fontSize = Math.max(14, Number(this.activePreferences.fontSize || 18) || 18);
        const lineHeight = Math.max(1.15, Number(this.activePreferences.lineHeight || 1.7) || 1.7);
        const reserveLines = (this.isCompactLayout ? 1.9 : 1.25);
        const reserve = Math.ceil(fontSize * lineHeight * reserveLines);
        return Math.max((this.isCompactLayout ? 34 : 28), reserve);
    }

    measureElementContentInnerHeight(contentNode) {
        return readerPaginationUtils.measureElementContentInnerHeight(contentNode, (node) => this.getDeepestLastElement(node));
    }

    measureContentInnerHeight(contentNode) {
        return readerPaginationUtils.measureContentInnerHeight(contentNode, (node) => this.getDeepestLastElement(node));
    }

    doesPagedMeasureOverflow(measureHost, measureHtml = null, fitFootnotes = false, measuredHeightLimit) {
        if (!measureHost)
            return false;

        const availableHeight = measuredHeightLimit ?? this.getPagedMeasureAvailableHeight(measureHost);
        if (!availableHeight)
            return false;

        const htmlNode = (measureHtml || measureHost.querySelector('.reader-html') || null);
        const pageLayout = htmlNode?.querySelector('.reader-page-layout');
        const footnotes = pageLayout?.lastElementChild;
        let contentNode = (
            pageLayout
            || (htmlNode && htmlNode.querySelector('.reader-page-content'))
            || htmlNode
            || measureHost
        );
        const limit = Math.max(0, availableHeight - 12);
        const measure = () => Math.max(
            contentNode.scrollHeight || 0,
            contentNode.offsetHeight || 0,
            contentNode.clientHeight || 0,
            this.measureContentInnerHeight(contentNode),
        );
        let measuredHeight = measure();
        if (footnotes && measuredHeight > limit) {
            const lineHeight = parseFloat(window.getComputedStyle(htmlNode).lineHeight) || 0;
            const gap = parseFloat(window.getComputedStyle(pageLayout).rowGap) || 0;
            const inset = footnotes.offsetHeight - footnotes.clientHeight;
            const padding = parseFloat(window.getComputedStyle(footnotes).paddingTop) || 0;
            const noteLimit = limit - lineHeight - gap - inset - padding;
            const oversized = Array.from(footnotes.children).filter(note => note.offsetHeight > noteLimit);
            for (const note of oversized)
                note.remove();
            if (oversized.length)
                measuredHeight = measure();

            // A single unsplittable unit can still reference more notes than fit.
            // Its remaining links lead to the full notes at the end of the book.
            if (fitFootnotes) {
                while (footnotes.lastElementChild && measuredHeight > limit) {
                    footnotes.lastElementChild.remove();
                    measuredHeight = measure();
                }
            }
            if (!footnotes.firstElementChild) {
                contentNode = pageLayout.firstElementChild;
                pageLayout.replaceWith(contentNode);
                measuredHeight = measure();
            }
        }

        if (this.readerDebugEnabled) {
            this.readerDebug = Object.assign({}, this.readerDebug, {
                measureContentHeight: Math.round(measuredHeight),
                measureOverflowPx: Math.round(measuredHeight - availableHeight),
            });
        }

        return measuredHeight > limit;
    }

    getPageOffsetByIndex(index = 0) {
        const {pageOffsets, maxScroll} = this.pagedMetrics;
        const safeIndex = Math.max(0, Math.min(pageOffsets.length - 1, index));
        const offset = (pageOffsets[safeIndex] !== undefined ? pageOffsets[safeIndex] : 0);
        return Math.max(0, Math.min(maxScroll, offset));
    }

    syncPagedProgress(save = false) {
        if (!this.isPagedMode)
            return;
        if (!this.pagedPages.length)
            return;
        const partial = this.pagesStreaming && this.pagedBuildInProgress;
        if (!save && (this.restorePending || partial))
            return;

        const safeIndex = Math.max(0, Math.min(this.totalPagedLogicalPages - 1, this.currentPageIndex));
        const currentPage = this.pagedPages[safeIndex] || null;
        const sectionId = String((currentPage && currentPage.sectionId) || '').trim()
            || (this.contents[0] ? this.contents[0].id : '');
        const anchor = this.capturePagedReflowAnchor() || {};
        this.rememberStableReaderReflowAnchor(anchor);
        const textSnippet = String(anchor.textSnippet || '').trim();
        const textOffset = Number(anchor.textOffset);
        // A partial page count cannot be the denominator of a saved position.
        const documentLength = partial && textOffset >= 0 ? this.getReaderDocumentSearchText().length : 0;
        const percent = partial
            ? (documentLength ? Math.min(1, textOffset / documentLength) : this.progress.percent)
            : (this.totalPagedLogicalPages > 1 ? safeIndex / (this.totalPagedLogicalPages - 1) : 0);

        this.currentPageIndex = safeIndex;
        this.currentSectionId = sectionId;
        this.progress = Object.assign({}, this.progress, {
            percent,
            sectionId,
            pageIndex: safeIndex,
            textOffset: Number.isFinite(textOffset) ? textOffset : -1,
            textSnippet,
            updatedAt: new Date().toISOString(),
        });

        if (save) {
            this.writeStoredReaderProgress();
            this.queuePersistProgress();
        }
    }

    setCurrentPagedPage(index = 0, save = false) {
        if (!this.isPagedMode || (save && this.isPagedLayoutWaiting))
            return;
        if (save)
            this.clearPendingReaderNavigationRestore();

        const rawIndex = Math.max(0, Math.min(this.totalPagedLogicalPages - 1, Math.round(index)));
        const nextIndex = this.isDualPagedSpread ? rawIndex - (rawIndex % this.pagedStep) : rawIndex;
        const previousIndex = this.currentPageIndex;
        if (this.reflowPageStartOverride && Number(this.reflowPageStartOverride.pageIndex) !== nextIndex)
            this.reflowPageStartOverride = null;
        this.pageTurnDirection = (nextIndex < this.currentPageIndex ? -1 : 1);
        this.currentPageIndex = nextIndex;
        if (nextIndex !== previousIndex) {
            if (save && this.pagesStreaming)
                this.previewPageTurned = true;
            this.bottomClipPageActivityAt = Date.now();
            this.resetBottomClipCalibrationSample();
        }
        if (save) {
            this.$nextTick(() => {
                requestAnimationFrame(() => {
                    if (!this.isPagedMode || this.currentPageIndex !== nextIndex)
                        return;
                    this.syncPagedProgress(true);
                });
            });
        } else {
            this.syncPagedProgress(false);
        }
    }

    getPageIndexForSection(sectionId = '') {
        const safeId = String(sectionId || '').trim();
        if (!safeId)
            return -1;

        const directIndex = this.pagedPages.findIndex((page) => String(page.sectionId || '').trim() === safeId);
        if (directIndex >= 0)
            return directIndex;

        const sectionIndex = this.contents.findIndex((item) => item.id === safeId);
        if (sectionIndex < 0)
            return -1;

        for (let index = 0; index < this.pagedPages.length; index += 1) {
            const pageSectionId = String((this.pagedPages[index] || {}).sectionId || '').trim();
            const pageSectionIndex = this.contents.findIndex((item) => item.id === pageSectionId);
            if (pageSectionIndex >= sectionIndex)
                return index;
        }

        return -1;
    }

    scheduleSnapToNearestPage() {
        if (!this.isPagedMode)
            return;
        this.clearSnapTimer();
        this.snapTimer = setTimeout(() => {
            this.snapTimer = null;
            this.snapToNearestPage();
        }, 140);
    }

    getPagedScroll() {
        if (!this.isPagedMode)
            return 0;

        return this.currentPagedPageIndex;
    }

    setPagedScroll(value = 0) {
        this.setCurrentPagedPage(value, false);
    }

    scrollToPagedOffset(value = 0, behavior = 'auto') {
        const nextIndex = Math.round(Number(value || 0) || 0);
        if (behavior === 'smooth') {
            this.pageTurnAnimating = true;
            clearTimeout(this.pageTurnTimer);
            this.pageTurnTimer = setTimeout(() => {
                this.pageTurnAnimating = false;
            }, 220);
        }
        this.setCurrentPagedPage(nextIndex, true);
    }

    async toggleFullscreen() {
        try {
            if (document.fullscreenElement) {
                await document.exitFullscreen();
            } else if (document.documentElement.requestFullscreen) {
                await document.documentElement.requestFullscreen();
            }
        } catch(e) {
            // ignore browser-specific fullscreen failures
        }
    }

    normalizeBinaryType(type = '') {
        return readerPaginationUtils.normalizeBinaryType(type);
    }

    sanitizeContents(list = []) {
        return (Array.isArray(list) ? list : [])
            .map((item, index) => ({
                id: `section-${index + 1}`,
                title: this.decodeReaderText(item && item.title ? item.title : '').trim(),
            }))
            .filter((item) => item.title);
    }

    extractReaderContents(parser) {
        const result = [];
        const getNodeText = (node) => {
            const parts = [];
            node.eachDeepSelf((item) => {
                if (item.type === parser.TEXT || item.type === parser.CDATA)
                    parts.push(item.value);
            });

            return parts.join(' ').replace(/\s+/g, ' ').trim();
        };
        const walk = (sections, level = 0) => {
            for (const section of sections) {
                const titleNode = section.$$('/title/');
                const title = (titleNode && titleNode.count) ? getNodeText(titleNode) : '';
                if (title)
                    result.push({title, level});
                if (result.length >= 200)
                    return;

                const childSections = section.$$array('/section');
                if (childSections.length)
                    walk(childSections, level + 1);
                if (result.length >= 200)
                    return;
            }
        };

        for (const body of parser.$$array('/body')) {
            const attrs = body.attrs() || {};
            const bodyName = String(attrs.name || '').trim().toLowerCase();
            if (bodyName === 'notes')
                continue;

            walk(body.$$array('/section'));
            if (result.length >= 200)
                break;
        }

        return result;
    }

    escapeCssId(id = '') {
        const value = String(id || '');
        if (typeof(CSS) !== 'undefined' && CSS.escape)
            return CSS.escape(value);
        return value.replace(/([ #;?%&,.+*~\\':"!^$[\]()=>|/@])/g, '\\$1');
    }

    wrapPagedContentHtml(parts) {
        return readerPaginationUtils.wrapPagedContentHtml(parts);
    }

    indexReaderPageFootnotes(root) {
        this.readerPageFootnotes = readerPaginationUtils.indexReaderPageFootnotes(root);
    }

    buildPagedFootnotesHtml(parts) {
        return readerPaginationUtils.buildPagedFootnotesHtml(parts, {
            showPageFootnotes: this.showPageFootnotes,
            readerPageFootnotes: this.readerPageFootnotes,
            ariaLabel: this.uiText.pageFootnotes,
        });
    }

    wrapPagedFootnotes(html, footnotesHtml) {
        return readerPaginationUtils.wrapPagedFootnotes(html, footnotesHtml);
    }

    wrapPagedMeasureHtml(parts = []) {
        return this.wrapPagedFootnotes(this.wrapPagedContentHtml(parts), this.buildPagedFootnotesHtml(parts));
    }

    createPagedPage(parts, sectionId, measureHost, measureHtml) {
        const html = this.wrapPagedContentHtml(parts);
        let footnotesHtml = this.buildPagedFootnotesHtml(parts);
        if (footnotesHtml) {
            measureHtml.innerHTML = this.wrapPagedFootnotes(html, footnotesHtml);
            this.doesPagedMeasureOverflow(measureHost, measureHtml, true);
            footnotesHtml = measureHtml.querySelector('.reader-page-footnotes')?.outerHTML || '';
        }
        return {html, footnotesHtml, sectionId, anchorIds: this.collectPagedAnchorIdsFromUnits(parts, sectionId)};
    }

    extractPagedContentUnits(html = '') {
        return readerPaginationUtils.extractPagedContentUnits(html);
    }

    // Only the following page can contribute content to this one. Once this
    // pair has been fitted, the first page is safe to show and never moves.
    compactMobilePair(page, next, measureHost, measureHtml) {
        // The splitter already tried this exact boundary. If the preceding
        // page took any of our content, finalizePage omits this hint.
        if (page.rejected && page.rejected === next.units[0])
            return;
        while (next.units.length) {
            const candidateUnits = page.units.concat(next.units[0]);
            measureHtml.innerHTML = this.wrapPagedMeasureHtml(candidateUnits);
            if (this.doesPagedMeasureOverflow(measureHost, measureHtml)) {
                const splitUnits = this.splitUnitToFitCurrentPage({html: next.units[0]}, page.units);
                if (splitUnits.length > 1) {
                    const firstSplitUnit = splitUnits[0];
                    const remainingSplitUnits = splitUnits.slice(1).map((unit) => unit.html).filter(Boolean);
                    const splitCandidateUnits = page.units.concat(firstSplitUnit.html);
                    measureHtml.innerHTML = this.wrapPagedMeasureHtml(splitCandidateUnits);
                    if (firstSplitUnit.html && remainingSplitUnits.length && !this.doesPagedMeasureOverflow(measureHost, measureHtml)) {
                        page.units.push(firstSplitUnit.html);
                        next.units.splice(0, 1, ...remainingSplitUnits);
                    }
                }
                break;
            }

            page.units.push(next.units.shift());
        }
    }

    compactMobilePagedPages(pages = [], measureHost = null, measureHtml = null) {
        if (!this.isCompactLayout || !this.isPagedMode || !measureHost || !measureHtml || !Array.isArray(pages) || pages.length < 2)
            return pages;

        const compacted = pages.map((page) => Object.assign({}, page, {
            units: this.extractPagedContentUnits(page.html),
        }));

        let tail = null;
        for (const page of compacted) {
            if (tail) this.compactMobilePair(tail, page, measureHost, measureHtml);
            if (page.units.length) tail = page;
        }

        const result = compacted
            .filter((page) => page.units && page.units.length && !this.isBlankPagedPageUnits(page.units))
            .map((page) => this.createPagedPage(page.units, page.sectionId || '', measureHost, measureHtml));
        measureHtml.innerHTML = '';
        return result;
    }

    collectPagedAnchorIdsFromUnits(units = [], sectionId = '') {
        return readerPaginationUtils.collectPagedAnchorIdsFromUnits(units, sectionId);
    }

    splitTextIntoReadableChunks(text = '', targetLength = 420, minChunkLength = 140) {
        return readerPaginationUtils.splitTextIntoReadableChunks(text, targetLength, minChunkLength);
    }

    splitOversizedTextElement(root, unit = {}, options = {}) {
        if (!root || root.nodeType !== Node.ELEMENT_NODE)
            return [];

        const tagName = String(root.tagName || '').toLowerCase();
        const className = String(root.className || '');
        const canSplitText = (
            tagName === 'p'
            || tagName === 'blockquote'
            || className.includes('reader-paragraph')
            || className.includes('reader-epigraph')
            || className.includes('reader-cite')
        );
        if (!canSplitText)
            return [];

        const sourceText = String(root.textContent || '').replace(/\s+/g, ' ').trim();
        if (!sourceText)
            return [];

        const measureHost = (this.$refs ? this.$refs.pageMeasure : null);
        const measureHtml = (measureHost ? measureHost.querySelector('.reader-html') : null);
        const baseHtml = (Array.isArray(options.baseHtml) ? options.baseHtml : []).filter(Boolean);
        const allowOverflowFallback = (options.allowOverflowFallback !== false);
        const words = sourceText.split(/\s+/).filter(Boolean);
        if (words.length <= 1)
            return [];

        const fallback = () => this.wrapSplitTextChunks(root, unit, this.splitTextIntoReadableChunks(
            sourceText, this.isCompactLayout ? 220 : 420, this.isCompactLayout ? 90 : 140,
        ));
        if (!baseHtml.length) {
            const fastSplit = this.splitFastRootByLineBudget(root, unit, this.getFastPagedLineBudget(measureHost));
            if (fastSplit.length > 1)
                return fastSplit;
        } else if (measureHost && !this.isCompactLayout) {
            const fastBudget = this.getFastPagedLineBudget(measureHost);
            const usedLines = baseHtml.reduce((acc, item) => {
                const info = this.getFastPagedUnitInfo({html: item});
                return acc + (info ? info.lines : fastBudget);
            }, 0);
            const remainingLines = Math.max(1, fastBudget - usedLines);
            const fastSplit = this.splitFastRootByLineBudget(root, unit, remainingLines);
            if (fastSplit.length > 1)
                return fastSplit;
        }

        if (!measureHost || !measureHtml)
            return fallback();

        const chunks = [];
        let start = 0;

        // During this synchronous binary search only the last paragraph
        // changes. Footnote fitting can mutate the layout, so rebuild those
        // pages for every probe as before.
        const clone = root.cloneNode(false);
        let paragraph;
        let height;
        const fits = (end) => {
            const text = words.slice(start, end).join(' ');
            if (paragraph) {
                paragraph.textContent = text;
            } else {
                clone.textContent = text;
                measureHtml.innerHTML = this.wrapPagedMeasureHtml(baseHtml.concat(clone.outerHTML));
                if (tagName === 'p' && this.isCompactLayout && !measureHtml.querySelector('.reader-page-layout')) {
                    const last = measureHtml.querySelector('.reader-page-content')?.lastElementChild?.previousElementSibling;
                    if (last?.outerHTML === clone.outerHTML) {
                        paragraph = last;
                        height = this.getPagedMeasureAvailableHeight(measureHost);
                    }
                }
            }
            return !this.doesPagedMeasureOverflow(measureHost, measureHtml, false, height);
        };

        while (start < words.length) {
            let low = start + 1;
            let high = words.length;
            let best = -1;

            if (baseHtml.length && !allowOverflowFallback && this.isCompactLayout && words.length > 3) {
                if (!fits(1))
                    break;
                best = 1;
                low = 2;
            }

            while (low <= high) {
                const mid = Math.floor((low + high) / 2);
                if (fits(mid)) {
                    best = mid;
                    low = mid + 1;
                } else {
                    high = mid - 1;
                }
            }

            if (best <= start) {
                if (!allowOverflowFallback)
                    break;
                best = Math.min(words.length, start + 1);
            }

            const chunk = words.slice(start, best).join(' ').trim();
            if (!chunk)
                break;

            chunks.push(chunk);
            start = best;
            if (baseHtml.length && start < words.length) {
                // Only the first part shares the current page. The remaining
                // text will be measured again on the next page.
                chunks.push(words.slice(start).join(' '));
                start = words.length;
            }
        }

        measureHtml.innerHTML = '';
        if (chunks.length <= 1 || start < words.length)
            return (allowOverflowFallback ? fallback() : []);

        return this.wrapSplitTextChunks(root, unit, chunks);
    }

    wrapSplitTextChunks(root, unit = {}, chunks = []) {
        return readerPaginationUtils.wrapSplitTextChunks(root, unit, chunks);
    }

    wrapSplitHtmlChunks(root, unit = {}, chunks = []) {
        return readerPaginationUtils.wrapSplitHtmlChunks(root, unit, chunks);
    }

    getPagedTextMeasureContext() {
        if (typeof document === 'undefined')
            return null;

        if (!this.pagedTextMeasureCanvas)
            this.pagedTextMeasureCanvas = document.createElement('canvas');

        if (!this.pagedTextMeasureContext)
            this.pagedTextMeasureContext = this.pagedTextMeasureCanvas.getContext('2d');

        return this.pagedTextMeasureContext || null;
    }

    getPagedMeasureTextFont(root = null) {
        return readerPaginationUtils.getPagedMeasureTextFont(root, {
            fontSize: this.activePreferences.fontSize,
            fontFamilyCss: this.readerFontFamilyCss,
        });
    }

    getPagedInlineTextFont(root = null, token = {}) {
        return readerPaginationUtils.getPagedInlineTextFont(root, token, {
            fontSize: this.activePreferences.fontSize,
            fontFamilyCss: this.readerFontFamilyCss,
        });
    }

    getFastPagedLineBudget(measureHost = null) {
        const availableHeight = this.getPagedMeasureAvailableHeight(measureHost || (this.$refs ? this.$refs.pageMeasure : null));
        const fontSize = Math.max(14, Number(this.activePreferences.fontSize || 18) || 18);
        const lineHeight = Math.max(1.15, Number(this.activePreferences.lineHeight || 1.7) || 1.7);
        const linePx = Math.max(18, Math.round(fontSize * lineHeight));
        const reserveLines = this.isCompactLayout ? 0.05 : 0.35;
        return Math.max(2, Math.floor((availableHeight / linePx) - reserveLines));
    }

    getFastPagedColumnWidth() {
        const paddingX = Math.max(0, Number(this.pagePaddingLeft || 0) + Number(this.pagePaddingRight || 0));
        return Math.max(120, this.pageMeasureFrameWidth - paddingX - 2);
    }

    getFastPagedMeasureContextOptions() {
        return {
            isCompactLayout: this.isCompactLayout,
            isPagedMode: this.isPagedMode,
            fontOptions: {
                fontSize: this.activePreferences.fontSize,
                fontFamilyCss: this.readerFontFamilyCss,
            },
            getLineBudget: () => this.getFastPagedLineBudget(),
            getMeasureContext: () => this.getPagedTextMeasureContext(),
            getColumnWidth: () => this.getFastPagedColumnWidth(),
        };
    }

    getFastPagedRootMarginLines(root = null) {
        return readerPaginationUtils.getFastPagedRootMarginLines(root, this.isPagedMode);
    }

    canFastMeasurePagedRoot(root = null) {
        if (this.hasCustomPagedTypography)
            return false;
        return readerPaginationUtils.canFastMeasurePagedRoot(root);
    }

    isFastPagedContainerRoot(root = null) {
        return readerPaginationUtils.isFastPagedContainerRoot(root);
    }

    getFastPagedChildElements(root = null) {
        return readerPaginationUtils.getFastPagedChildElements(root);
    }

    inlineWrapperForElement(element = null) {
        return readerPaginationUtils.inlineWrapperForElement(element);
    }

    buildPagedInlineTokens(root = null) {
        return readerPaginationUtils.buildPagedInlineTokens(root);
    }

    estimatePagedTextLinesForRoot(root = null) {
        return readerPaginationUtils.estimatePagedTextLinesForRoot(root, this.getFastPagedMeasureContextOptions());
    }

    getPagedUnitRoot(unit = {}) {
        return readerPaginationUtils.getPagedUnitRoot(unit);
    }

    describePagedUnitRoot(root = null) {
        return readerPaginationUtils.describePagedUnitRoot(root);
    }

    getFastPagedUnitInfo(unit = {}) {
        const root = this.getPagedUnitRoot(unit);
        if (!root || !this.canFastMeasurePagedRoot(root))
            return null;

        return {
            root,
            lines: this.estimatePagedTextLinesForRoot(root),
        };
    }

    splitTextRootByLineBudget(root = null, unit = {}, maxLines = 1) {
        return readerPaginationUtils.splitTextRootByLineBudget(root, unit, maxLines, this.getFastPagedMeasureContextOptions());
    }

    splitFastRootByLineBudget(root = null, unit = {}, maxLines = 1) {
        return readerPaginationUtils.splitFastRootByLineBudget(root, unit, maxLines, this.getFastPagedMeasureContextOptions());
    }

    splitContainerRootByLineBudget(root = null, unit = {}, maxLines = 1) {
        return readerPaginationUtils.splitContainerRootByLineBudget(root, unit, maxLines, this.getFastPagedMeasureContextOptions());
    }

    splitOversizedUnit(unit = {}) {
        const html = String(unit.html || '').trim();
        if (!html || typeof(document) === 'undefined')
            return [];

        const host = document.createElement('div');
        host.innerHTML = html;

        if (host.childNodes.length !== 1 || !host.firstChild || host.firstChild.nodeType !== Node.ELEMENT_NODE)
            return [];

        const root = host.firstChild;
        if (this.isPagedFootnoteParagraph(root))
            return this.splitPagedFootnoteParagraph(root, unit, []);

        const childNodes = Array.from(root.childNodes || []).filter((child) => (
            child.nodeType !== Node.TEXT_NODE || String(child.textContent || '').trim()
        ));

        if (childNodes.length <= 1)
            return this.splitOversizedTextElement(root, unit);

        const childSplit = readerPaginationUtils.splitPagedElementChildren(childNodes, unit);
        return (childSplit.length ? childSplit : this.splitOversizedTextElement(root, unit));
    }

    splitUnitToFitCurrentPage(unit = {}, currentUnits = []) {
        const html = String(unit.html || '').trim();
        if (!html || typeof(document) === 'undefined' || !Array.isArray(currentUnits) || !currentUnits.length)
            return [];

        const host = document.createElement('div');
        host.innerHTML = html;

        if (host.childNodes.length !== 1 || !host.firstChild || host.firstChild.nodeType !== Node.ELEMENT_NODE)
            return [];

        const root = host.firstChild;
        if (this.isPagedFootnoteParagraph(root))
            return this.splitPagedFootnoteParagraph(root, unit, currentUnits);

        const childNodes = Array.from(root.childNodes || []).filter((child) => (
            child.nodeType !== Node.TEXT_NODE || String(child.textContent || '').trim()
        ));

        if (childNodes.length <= 1) {
            return this.splitOversizedTextElement(root, unit, {
                baseHtml: currentUnits,
                allowOverflowFallback: false,
            });
        }

        return readerPaginationUtils.splitPagedElementChildren(childNodes, unit);
    }

    isPagedFootnoteParagraph(root) {
        return readerPaginationUtils.isPagedFootnoteParagraph(root, this.readerPageFootnotes);
    }

    splitPagedFootnoteParagraph(root, unit, currentUnits) {
        const measureHost = this.$refs.pageMeasure;
        const measureHtml = measureHost?.querySelector('.reader-html');
        if (!measureHtml)
            return [];

        // Keep links atomic and preserve the exact inline markup on each side.
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, node => {
            if (node.nodeType === Node.TEXT_NODE || node.nodeName === 'BR')
                return NodeFilter.FILTER_ACCEPT;
            return node.matches('a[data-reader-target]') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_SKIP;
        });
        const boundaries = [];
        while (walker.nextNode()) {
            const node = walker.currentNode;
            if (node.nodeName === 'BR') {
                boundaries.push([node.parentNode, Array.from(node.parentNode.childNodes).indexOf(node) + 1]);
            } else {
                for (const match of node.data.matchAll(/[ \t\r\n]+(?=\S)/g))
                    boundaries.push([node, match.index + match[0].length]);
            }
        }

        const range = document.createRange();
        const clone = () => {
            const fragment = root.cloneNode(false);
            fragment.append(range.cloneContents());
            return fragment;
        };
        range.selectNodeContents(root);
        let low = 0;
        let high = boundaries.length - 1;
        let best = -1;
        while (low <= high) {
            const middle = Math.floor((low + high) / 2);
            range.setEnd(...boundaries[middle]);
            measureHtml.innerHTML = this.wrapPagedMeasureHtml(currentUnits.concat(clone().outerHTML));
            if (this.doesPagedMeasureOverflow(measureHost, measureHtml)) {
                high = middle - 1;
            } else {
                best = middle;
                low = middle + 1;
            }
        }
        if (best < 0)
            return [];

        range.setEnd(...boundaries[best]);
        const first = clone();
        range.selectNodeContents(root);
        range.setStart(...boundaries[best]);
        const rest = clone();
        if (!first.textContent.trim() || !rest.textContent.trim())
            return [];

        rest.removeAttribute('id');
        rest.removeAttribute('data-reader-note-anchor');
        const firstIds = new Set(Array.from(first.querySelectorAll('[id]'), node => node.id));
        for (const node of rest.querySelectorAll('[id]')) {
            if (firstIds.has(node.id))
                node.removeAttribute('id');
        }
        return [
            {html: first.outerHTML, breakBefore: !!unit.breakBefore, sectionId: unit.sectionId || first.id},
            {html: rest.outerHTML, breakBefore: false, sectionId: ''},
        ];
    }

    buildPagedUnits() {
        const units = [];
        const pushUnit = (html = '', opts = {}) => {
            if (!String(html || '').trim())
                return;
            units.push({
                html,
                breakBefore: !!opts.breakBefore,
                sectionId: String(opts.sectionId || '').trim(),
            });
        };

        if (this.coverSrc) {
            const dimensions = (this.coverIntrinsicWidth > 0 && this.coverIntrinsicHeight > 0)
                ? ` width="${this.coverIntrinsicWidth}" height="${this.coverIntrinsicHeight}"`
                : '';
            const aspectStyle = (this.coverIntrinsicWidth > 0 && this.coverIntrinsicHeight > 0)
                ? ` style="--reader-cover-aspect: ${this.coverIntrinsicWidth} / ${this.coverIntrinsicHeight}"`
                : '';
            pushUnit(`<div class="reader-cover-box"><img src="${this.escapeHtml(this.coverSrc)}" class="reader-cover"${dimensions}${aspectStyle} alt="${this.escapeHtml(this.title)}"></div>`);
        }
        if (this.seriesLine)
            pushUnit(`<div class="reader-series">${this.escapeHtml(this.seriesLine)}</div>`);
        if (this.title)
            pushUnit(`<h1 class="reader-heading">${this.escapeHtml(this.title)}</h1>`);
        if (this.authorLine)
            pushUnit(`<div class="reader-subheading">${this.escapeHtml(this.authorLine)}</div>`);

        const root = document.createElement('div');
        root.innerHTML = this.readerHtml || '';
        // Reuse the pagination DOM before footnote indexing changes it.
        this.documentSearchText?.usePlainText(root);
        this.indexReaderPageFootnotes(root);

        const firstId = element => element.id || (element.childElementCount && element.querySelector('[id]')?.id) || '';
        const flattenNode = (node, sectionBreak = false, noteAnchor = '') => {
            if (!node)
                return;

            if (node.nodeType === Node.TEXT_NODE) {
                const text = String(node.textContent || '').trim();
                const anchorAttribute = noteAnchor ? ` data-reader-note-anchor="${noteAnchor}"` : '';
                if (text)
                    pushUnit(`<p class="reader-paragraph"${anchorAttribute}>${this.escapeHtml(text)}</p>`, {breakBefore: sectionBreak});
                return;
            }

            if (node.nodeType !== Node.ELEMENT_NODE)
                return;

            const element = node;
            const targetAnchor = noteAnchor || (this.readerPageFootnotes.has(element.id) ? encodeURIComponent(element.id) : '');
            if (
                element.classList.contains('reader-section')
                || element.classList.contains('reader-section-block')
                || element.classList.contains('reader-notes')
            ) {
                const containerSectionId = String(element.id || '').trim();
                const children = Array.from(element.childNodes).filter((child) => (
                    child.nodeType !== Node.TEXT_NODE || String(child.textContent || '').trim()
                ));
                if (!children.length) {
                    if (targetAnchor)
                        element.dataset.readerNoteAnchor = targetAnchor;
                    pushUnit(element.outerHTML, {
                        breakBefore: sectionBreak,
                        sectionId: containerSectionId,
                    });
                    return;
                }

                let first = true;
                for (const child of children) {
                    const sectionId = (child.nodeType === Node.ELEMENT_NODE
                        ? (firstId(child) || (first ? containerSectionId : ''))
                        : '');
                    const firstGeneratedUnitIndex = units.length;
                    flattenNode(child, (sectionBreak && first), first ? targetAnchor : '');
                    if (sectionId && units.length > firstGeneratedUnitIndex) {
                        units[firstGeneratedUnitIndex].sectionId = sectionId;
                        units[firstGeneratedUnitIndex].breakBefore = units[firstGeneratedUnitIndex].breakBefore || (sectionBreak && first);
                    }
                    first = false;
                }
                return;
            }

            const sectionId = firstId(element);
            const breakBefore = sectionBreak;
            if (targetAnchor)
                element.dataset.readerNoteAnchor = targetAnchor;
            pushUnit(element.outerHTML, {breakBefore, sectionId});
        };

        for (const node of Array.from(root.childNodes)) {
            const isSection = (node.nodeType === Node.ELEMENT_NODE && node.classList.contains('reader-section-block'));
            flattenNode(node, isSection);
        }

        return units;
    }

    buildPagedPages() {
        if (!this.isPagedMode) {
            this.pagedPages = [];
            return;
        }

        const measureHost = this.$refs ? this.$refs.pageMeasure : null;
        if (!measureHost)
            return;

        const measureHtml = measureHost.querySelector('.reader-html');
        if (!measureHtml)
            return;

        const queue = this.buildPagedUnits().slice();
        const pages = [];
        let currentUnits = [];
        let activeSectionId = '';
        let currentPageSectionId = '';

        const applyUnits = (list) => {
            measureHtml.innerHTML = this.wrapPagedMeasureHtml(list);
        };
        const finalizePage = () => {
            if (!currentUnits.length)
                return;
            if (!this.isBlankPagedPageUnits(currentUnits)) {
                pages.push(this.createPagedPage(currentUnits, currentPageSectionId || activeSectionId || '', measureHost, measureHtml));
            }
            currentUnits = [];
            currentPageSectionId = activeSectionId || '';
            applyUnits([]);
        };

        applyUnits([]);
        for (let index = 0; index < queue.length; index += 1) {
            const unit = queue[index];
            if (unit.sectionId)
                activeSectionId = unit.sectionId;
            if (unit.breakBefore && currentUnits.length && !this.isCompactLayout) {
                finalizePage();
                currentPageSectionId = unit.sectionId || activeSectionId || '';
            }

            const candidateUnits = currentUnits.concat(unit.html);
            applyUnits(candidateUnits);
            if (this.doesPagedMeasureOverflow(measureHost, measureHtml) && !currentUnits.length) {
                const splitUnits = this.splitOversizedUnit(unit);
                if (splitUnits.length) {
                    queue.splice(index, 1, ...splitUnits);
                    index -= 1;
                    applyUnits([]);
                    continue;
                }
            }

            if (this.doesPagedMeasureOverflow(measureHost, measureHtml) && currentUnits.length) {
                const fitCurrentPageSplit = this.splitUnitToFitCurrentPage(unit, currentUnits);
                if (fitCurrentPageSplit.length) {
                    queue.splice(index, 1, ...fitCurrentPageSplit);
                    index -= 1;
                    applyUnits(currentUnits);
                    continue;
                }

                finalizePage();
                currentPageSectionId = unit.sectionId || activeSectionId || '';
                currentUnits = [unit.html];
                applyUnits(currentUnits);
                if (this.doesPagedMeasureOverflow(measureHost, measureHtml)) {
                    const splitUnits = this.splitOversizedUnit(unit);
                    if (splitUnits.length) {
                        currentUnits = [];
                        applyUnits([]);
                        queue.splice(index, 1, ...splitUnits);
                        index -= 1;
                        continue;
                    }
                }
            } else {
                currentUnits = candidateUnits;
                if (unit.sectionId && !currentPageSectionId)
                    currentPageSectionId = unit.sectionId;
            }
        }

        finalizePage();
        let finalPages = (pages.length ? pages : [{
            html: this.readerHtml || '',
            sectionId: '',
            anchorIds: this.collectPagedAnchorIdsFromUnits([this.readerHtml || ''], ''),
        }]);
        finalPages = this.compactMobilePagedPages(finalPages, measureHost, measureHtml);
        this.pagedPages = finalPages;
        this.currentPageIndex = Math.max(0, Math.min(this.pagedPages.length - 1, this.currentPageIndex));
        this.pagedLayoutSignature = this.getPagedLayoutSignature();
        this.committedPagedContentSize = this.pagedContentSize;
        this.noteCompactChromeTotalPages();
        this.rebuildSearchResults(false);
    }

    async buildPagedPagesChunked(jobId = 0) {
        if (!this.isPagedMode) {
            this.pagedPages = [];
            return false;
        }

        if (jobId && jobId !== this.pagedBuildJobId)
            return false;
        if (this.pagedBuildInProgress) {
            this.pagedBuildNeedsRefresh = true;
            return false;
        }

        const measureHost = this.$refs ? this.$refs.pageMeasure : null;
        if (!measureHost)
            return false;

        const measureHtml = measureHost.querySelector('.reader-html');
        if (!measureHtml)
            return false;

        this.syncBottomClipCompensationGeometry();
        const buildOwnerJobId = jobId || this.pagedBuildJobId;
        const buildCalibrationKey = this.getBottomClipCompensationGeometryKey();
        const buildLayoutSignature = this.getPagedLayoutSignature();
        const buildContentSize = this.pagedContentSize;
        const buildSourceKey = this.readerSourceKey;
        const layoutCacheKey = buildCalibrationKey ? buildLayoutSignature : '';
        let cachedLayout = this.takePagedLayoutCacheEntry(layoutCacheKey);
        let diskKey = cachedLayout?.diskKey || '';
        const lookupStarted = performance.now();
        if (!cachedLayout && layoutCacheKey && this.readerHtml && pageCache.available()) {
            const scope = this.currentUserId || '';
            const digest = this.pagedDocumentDigest ||= pageCache.documentDigest([
                this.readerHtml, this.title, this.seriesLine, this.authorLine, this.coverSrc,
                this.coverIntrinsicWidth, this.coverIntrinsicHeight,
            ]);
            diskKey = pageCache.storageKey(await digest, scope, layoutCacheKey, measureHtml);
            const pages = await pageCache.readPages(diskKey);
            if (buildOwnerJobId !== this.pagedBuildJobId || this.pagedBuildInProgress ||
                digest !== this.pagedDocumentDigest || scope !== (this.currentUserId || '') ||
                buildSourceKey !== this.readerSourceKey || buildLayoutSignature !== this.getPagedLayoutSignature() ||
                buildCalibrationKey !== this.getBottomClipCompensationGeometryKey()) return false;
            if (pages) {
                const root = measureHtml.ownerDocument.createElement('div');
                root.innerHTML = this.readerHtml;
                this.indexReaderPageFootnotes(root);
                cachedLayout = {type: 'complete', pages, buildProgressPercent: 100};
            }
        }
        if (cachedLayout && cachedLayout.type === 'complete' && Array.isArray(cachedLayout.pages) && cachedLayout.pages.length) {
            if (this.bookPreparing) {
                this.measureScrollerViewport();
                if (buildLayoutSignature !== this.getPagedLayoutSignature()) return false;
            }
            this.pagedPages = cachedLayout.pages;
            this.currentPageIndex = Math.max(0, Math.min(this.pagedPages.length - 1, this.currentPageIndex));
            this.pagedLayoutSignature = buildLayoutSignature;
            this.committedPagedContentSize = buildContentSize;
            this.pagedCommittedCalibrationKey = buildCalibrationKey;
            this.pagedCommittedCalibrationGeneration = buildOwnerJobId;
            this.pagedCommittedCalibrationAt = Date.now();
            this.resetBottomClipCalibrationSample();
            this.noteCompactChromeTotalPages();
            this.rebuildSearchResults(false);
            if (this.bookPreparing && this.restorePending)
                this.restoreSavedPagedLocation();
            this.storePagedLayoutCacheEntry(layoutCacheKey, cachedLayout);
            if (this.readerDebugEnabled) {
                this.readerDebug = Object.assign({}, this.readerDebug, {
                    paginationStats: Object.assign({}, cachedLayout.stats || {}, {
                        status: 'cached', durationMs: Math.round(performance.now() - lookupStarted),
                    }),
                });
            }
            return true;
        }

        const checkpoint = (cachedLayout && cachedLayout.type === 'partial') ? cachedLayout : null;
        const queue = checkpoint ? checkpoint.queue : this.buildPagedUnits().slice();
        const totalUnits = Math.max(1, (checkpoint && checkpoint.totalUnits) || queue.length || 1);
        const pages = checkpoint ? checkpoint.pages : [];
        let currentUnits = checkpoint ? checkpoint.currentUnits : [];
        let activeSectionId = checkpoint ? checkpoint.activeSectionId : '';
        let currentPageSectionId = checkpoint ? checkpoint.currentPageSectionId : '';
        let buildProgressPercent = Math.max(1, (checkpoint && checkpoint.buildProgressPercent) || 1);
        const startIndex = Math.max(0, Math.min(queue.length, (checkpoint && checkpoint.nextIndex) || 0));
        const buildStartedAt = (typeof performance !== 'undefined' ? performance.now() : Date.now());
        const streamPages = this.bookPreparing;
        const compact = this.isCompactLayout;
        const saved = this.progress || {};
        const hasSavedPlace = streamPages && (this.hasReaderProgressPlace(saved) || !!saved.textSnippet || saved.textOffset > 0);
        const preferred = Math.max(0, Number(saved.pageIndex) || 0);
        const needle = hasSavedPlace && this.normalizeReaderSearchText(saved.textSnippet ||
            (saved.textOffset >= 0 ? this.getReaderDocumentSearchText().slice(saved.textOffset, saved.textOffset + 80) : '')).toLowerCase().slice(0, 180);
        let checkedPages = 0;
        let targetPage = hasSavedPlace ? -1 : 0;
        const publishReadyPages = () => {
            if (!streamPages || this.isCompactLayout !== compact || !pages.length)
                return false;
            if (!this.pagesStreaming) {
                // With a percentage alone the destination depends on the final count.
                // Exact text matches can be published as soon as no later page can be closer.
                if (hasSavedPlace && needle && needle.length >= 12) {
                    for (; checkedPages < pages.length; checkedPages++) {
                        if (this.getHtmlReaderSearchText(pages[checkedPages].html).includes(needle)
                            && (targetPage < 0 || Math.abs(checkedPages - preferred) < Math.abs(targetPage - preferred)))
                            targetPage = checkedPages;
                    }
                    if (targetPage < 0 || pages.length <= preferred + Math.abs(targetPage - preferred)) return false;
                } else if (hasSavedPlace) {
                    if (saved.percent || saved.textSnippet || saved.textOffset >= 0) return false;
                    if (preferred > 0) targetPage = preferred;
                    else if (saved.sectionId) {
                        while (targetPage < 0 && checkedPages < pages.length) {
                            const page = pages[checkedPages++];
                            if (page.sectionId === saved.sectionId || page.anchorIds.includes(saved.sectionId)) targetPage = checkedPages - 1;
                        }
                    }
                }
                if (targetPage < 0 || pages.length < targetPage + this.pagedStep) return false;
                // The first page can be ready before the scroller's resize callback.
                this.measureScrollerViewport();
                if (buildLayoutSignature !== this.getPagedLayoutSignature()) {
                    this.pagedBuildNeedsRefresh = true;
                    return false;
                }
                this.pagedPages = pages.slice();
                this.committedPagedContentSize = buildContentSize;
                this.currentPageIndex = targetPage;
                this.pagesStreaming = true;
                if (hasSavedPlace) this.setCurrentPagedRestorePage(targetPage, saved);
                this.documentSearchText?.schedule();
                return true;
            }
            if (pages.length > this.pagedPages.length)
                this.pagedPages.push(...pages.slice(this.pagedPages.length));
            if (this.pendingStreamPage !== null && pages.length >= this.pendingStreamPage + this.pagedStep)
                this.setCurrentPagedPage(this.pendingStreamPage, true);
            return false;
        };
        const fallbackRoots = new Map((checkpoint && checkpoint.fallbackRoots) || []);
        const stats = Object.assign({
            status: 'building',
            totalUnits: queue.length,
            fastUnits: 0,
            domUnits: 0,
            fastSplits: 0,
            domSplits: 0,
            generatedFastSplitUnits: 0,
            generatedDomSplitUnits: 0,
            pages: 0,
            durationMs: 0,
            fallbackRoots: [],
        }, (checkpoint && checkpoint.stats) || {});

        const applyUnits = (list) => {
            measureHtml.innerHTML = this.wrapPagedMeasureHtml(list);
        };
        const publishStats = (status = stats.status) => {
            stats.status = status;
            stats.durationMs = Math.max(0, Math.round((typeof performance !== 'undefined' ? performance.now() : Date.now()) - buildStartedAt));
            stats.fallbackRoots = Array.from(fallbackRoots.entries())
                .sort((a, b) => b[1] - a[1])
                .slice(0, 5)
                .map(([label, count]) => `${label}:${count}`);
            this.readerDebug = Object.assign({}, this.readerDebug, {
                paginationStats: Object.assign({}, stats),
            });
        };
        const recordFallbackRoot = (unit) => {
            if (!this.readerDebugEnabled)
                return;
            const label = this.describePagedUnitRoot(this.getPagedUnitRoot(unit));
            fallbackRoots.set(label, (fallbackRoots.get(label) || 0) + 1);
        };
        // Keep only the unfinished tail instead of rebuilding a second copy
        // of the entire book after the last page has been measured.
        let mobileTail = checkpoint?.mobileTail || null;
        const flushMobileTail = () => {
            if (mobileTail && !this.isBlankPagedPageUnits(mobileTail.units))
                pages.push(this.createPagedPage(mobileTail.units, mobileTail.sectionId, measureHost, measureHtml));
            mobileTail = null;
        };
        const finalizePage = (rejected = '') => {
            if (!currentUnits.length)
                return;
            if (!this.isBlankPagedPageUnits(currentUnits)) {
                const sectionId = currentPageSectionId || activeSectionId || '';
                if (compact) {
                    const next = {sectionId, units: this.extractPagedContentUnits(this.wrapPagedContentHtml(currentUnits))};
                    if (mobileTail) {
                        this.compactMobilePair(mobileTail, next, measureHost, measureHtml);
                        if (next.units.length) flushMobileTail();
                    }
                    if (rejected && next.units.length === currentUnits.length
                        && next.units.every((html, i) => html === currentUnits[i]))
                        next.rejected = rejected;
                    if (next.units.length) mobileTail = next;
                } else {
                    pages.push(this.createPagedPage(currentUnits, sectionId, measureHost, measureHtml));
                }
            }
            stats.pages = pages.length;
            currentUnits = [];
            currentPageSectionId = activeSectionId || '';
            applyUnits([]);
        };
        let sliceStarted = performance.now();
        let lastTaskBreak = sliceStarted;
        let sliceHeight;
        let blockedBatchPage = -1;
        const overflows = () => {
            if (!streamPages) return this.doesPagedMeasureOverflow(measureHost, measureHtml);
            sliceHeight ??= this.getPagedMeasureAvailableHeight(measureHost);
            return this.doesPagedMeasureOverflow(measureHost, measureHtml, false, sliceHeight);
        };
        let publishedCount = 0;
        const maybeYield = async(index) => {
            if (jobId && jobId !== this.pagedBuildJobId)
                return;
            const firstPage = pages.length !== publishedCount && publishReadyPages();
            publishedCount = pages.length;
            if (streamPages ? !firstPage && performance.now() - sliceStarted < 10 : index <= 0 || index % 18 !== 0)
                return;
            const dynamicTotalUnits = Math.max(totalUnits, queue.length || 1, index + 1);
            const percent = Math.min(92, Math.max(1, Math.round((index / dynamicTotalUnits) * 92)));
            buildProgressPercent = Math.max(buildProgressPercent, percent);
            this.pagedBuildProgressPercent = buildProgressPercent;
            this.loadingMessage = `${this.uiText.loadingPages} ${buildProgressPercent}%`;
            if (!streamPages || firstPage || !window.scheduler?.yield) {
                await this.waitForAnimationFrames(1);
            } else if (performance.now() - lastTaskBreak >= 60) {
                // Chained scheduler continuations can outrank ordinary tasks
                // for the whole book. Let timers and image loads run too.
                await new Promise(resolve => setTimeout(resolve, 0));
                lastTaskBreak = performance.now();
            } else {
                await window.scheduler.yield();
            }
            sliceHeight = undefined;
            sliceStarted = performance.now();
        };
        const storePartialLayout = (nextIndex = 0) => {
            if (!layoutCacheKey || buildSourceKey !== this.readerSourceKey)
                return;
            this.storePagedLayoutCacheEntry(layoutCacheKey, {
                type: 'partial',
                diskKey,
                queue,
                totalUnits,
                pages,
                currentUnits,
                mobileTail,
                activeSectionId,
                currentPageSectionId,
                buildProgressPercent,
                nextIndex: Math.max(0, Math.min(queue.length, nextIndex)),
                fallbackRoots: Array.from(fallbackRoots.entries()),
                stats: Object.assign({}, stats, {status: 'paused'}),
            });
        };

        // A viewport rebuild can start after the reader has advanced several
        // pages since the last explicit layout refresh.
        if (this.activePagedPage)
            this.captureStableReaderStatus();
        this.pagedBuildOwnerJobId = buildOwnerJobId;
        this.pagedBuildInProgress = true;
        this.pagedBuildNeedsRefresh = false;
        this.pagedBuildSignature = buildLayoutSignature;
        this.pagedBuildStage = 'building';
        this.pagedBuildProgressPercent = buildProgressPercent;
        this.loadingMessage = `${this.uiText.loadingPages} ${buildProgressPercent}%`;
        if (this.readerDebugEnabled)
            publishStats('building');
        if (this.compactChromePagedBuildPending)
            this.touchCompactChromeBuildActivity();

        try {
            applyUnits(currentUnits);
            for (let index = startIndex; index < queue.length; index += 1) {
                if (this.pagedBuildNeedsRefresh || (jobId && jobId !== this.pagedBuildJobId)) {
                    storePartialLayout(index);
                    return false;
                }

                const unit = queue[index];
                if (unit.sectionId)
                    activeSectionId = unit.sectionId;
                if (unit.breakBefore && currentUnits.length && !this.isCompactLayout) {
                    finalizePage();
                    currentPageSectionId = unit.sectionId || activeSectionId || '';
                }

                // Plain consecutive paragraphs can share a single layout read.
                // Leave the exact page boundary and complex markup to the existing splitter.
                let end = index;
                while (streamPages && blockedBatchPage !== pages.length && end < Math.min(queue.length, index + 6)) {
                    const next = queue[end];
                    if (next.breakBefore || next.sectionId || !/^<p class="reader-paragraph">[^<]*<\/p>$/.test(next.html)) break;
                    end++;
                }
                if (end - index > 1) {
                    const batch = currentUnits.concat(queue.slice(index, end).map(item => item.html));
                    applyUnits(batch);
                    if (!overflows()) {
                        currentUnits = batch;
                        stats.domUnits += end - index;
                        index = end - 1;
                        await maybeYield(end);
                        continue;
                    }
                    blockedBatchPage = pages.length;
                }
                const candidateUnits = currentUnits.concat(unit.html);
                applyUnits(candidateUnits);
                // Use the rendered height for page breaks, including after the
                // reader toolbar changes the space available to the page.
                const candidateOverflows = overflows();

                stats.domUnits += 1;
                recordFallbackRoot(unit);
                if (candidateOverflows && !currentUnits.length) {
                    const splitUnits = this.splitOversizedUnit(unit);
                    if (splitUnits.length) {
                        stats.domSplits += 1;
                        stats.generatedDomSplitUnits += splitUnits.length;
                        queue.splice(index, 1, ...splitUnits);
                        index -= 1;
                        applyUnits([]);
                        await maybeYield(index + 1);
                        continue;
                    }
                }

                if (candidateOverflows && currentUnits.length) {
                    const fitCurrentPageSplit = this.splitUnitToFitCurrentPage(unit, currentUnits);
                    if (fitCurrentPageSplit.length) {
                        stats.domSplits += 1;
                        stats.generatedDomSplitUnits += fitCurrentPageSplit.length;
                        queue.splice(index, 1, ...fitCurrentPageSplit);
                        index -= 1;
                        applyUnits(currentUnits);
                        await maybeYield(index + 1);
                        continue;
                    }

                    finalizePage(unit.html);
                    currentPageSectionId = unit.sectionId || activeSectionId || '';
                    currentUnits = [unit.html];
                    applyUnits(currentUnits);
                    if (this.doesPagedMeasureOverflow(measureHost, measureHtml)) {
                        const splitUnits = this.splitOversizedUnit(unit);
                        if (splitUnits.length) {
                            stats.domSplits += 1;
                            stats.generatedDomSplitUnits += splitUnits.length;
                            currentUnits = [];
                            applyUnits([]);
                            queue.splice(index, 1, ...splitUnits);
                            index -= 1;
                            await maybeYield(index + 1);
                            continue;
                        }
                    }
                } else {
                    currentUnits = candidateUnits;
                    if (unit.sectionId && !currentPageSectionId)
                        currentPageSectionId = unit.sectionId;
                }

                await maybeYield(index + 1);
            }

            if (this.pagedBuildNeedsRefresh || (jobId && jobId !== this.pagedBuildJobId)) {
                storePartialLayout(queue.length);
                return false;
            }
            finalizePage();
            flushMobileTail();
            stats.pages = pages.length;
            const finalPages = (pages.length ? pages : [{
                html: this.readerHtml || '',
                sectionId: '',
                anchorIds: this.collectPagedAnchorIdsFromUnits([this.readerHtml || ''], ''),
            }]);
            if (!compact) {
                this.pagedBuildStage = 'finalizing';
                this.pagedBuildProgressPercent = 98;
                this.loadingMessage = `${this.uiText.loadingPagesFinalizing.replace('...', '')} 98%`;
                await this.waitForAnimationFrames(1);
            }
            if (jobId && jobId !== this.pagedBuildJobId) {
                storePartialLayout(queue.length);
                return false;
            }
            this.pagedBuildStage = 'finalizing';
            this.pagedBuildProgressPercent = 99;
            this.loadingMessage = `${this.uiText.loadingPagesFinalizing.replace('...', '')} 99%`;
            await this.waitForAnimationFrames(1);
            if (jobId && jobId !== this.pagedBuildJobId) {
                storePartialLayout(queue.length);
                return false;
            }
            this.pagedBuildProgressPercent = 100;
            this.loadingMessage = `${this.uiText.loadingPagesFinalizing.replace('...', '')} 100%`;
            // A reload as soon as pagination finishes must see the committed layout.
            await Promise.all([this.waitForAnimationFrames(1), pageCache.savePages(diskKey, finalPages)]);
            if (jobId && jobId !== this.pagedBuildJobId) {
                storePartialLayout(queue.length);
                return false;
            }
            if (
                this.pagedBuildNeedsRefresh
                || buildCalibrationKey !== this.getBottomClipCompensationGeometryKey()
                || buildLayoutSignature !== this.getPagedLayoutSignature()
            ) {
                storePartialLayout(queue.length);
                this.pagedBuildNeedsRefresh = true;
                return false;
            }
            this.pagedPages = finalPages;
            this.currentPageIndex = Math.max(0, Math.min(this.pagedPages.length - 1, this.currentPageIndex));
            this.pagedLayoutSignature = buildLayoutSignature;
            this.committedPagedContentSize = buildContentSize;
            this.pagedCommittedCalibrationKey = buildCalibrationKey;
            this.pagedCommittedCalibrationGeneration = buildOwnerJobId;
            this.pagedCommittedCalibrationAt = Date.now();
            this.resetBottomClipCalibrationSample();
            this.noteCompactChromeTotalPages();
            this.rebuildSearchResults(false);
            this.storePagedLayoutCacheEntry(layoutCacheKey, {
                type: 'complete',
                pages: finalPages,
                buildProgressPercent: 100,
                stats: Object.assign({}, stats, {status: 'done'}),
            });
            if (this.readerDebugEnabled)
                publishStats('done');
            return true;
        } finally {
            // A stale job must not reset the flags/signatures owned by a newer
            // pagination pass.
            if (this.pagedBuildOwnerJobId === buildOwnerJobId) {
                this.pagedBuildOwnerJobId = 0;
                this.pagedBuildInProgress = false;
                this.pagedBuildProgressPercent = 0;
                this.pagedBuildStage = 'idle';
                if (
                    String(this.loadingMessage || '').startsWith(this.uiText.loadingPages.replace('...', ''))
                    || String(this.loadingMessage || '').startsWith(this.uiText.loadingPagesFinalizing.replace('...', ''))
                )
                    this.loadingMessage = '';
                const completedBuildSignature = this.pagedBuildSignature;
                this.pagedBuildSignature = '';
                const isCurrentJob = (!jobId || jobId === this.pagedBuildJobId);
                if (isCurrentJob) {
                    if (this.compactChromePagedBuildPending)
                        this.touchCompactChromeBuildActivity();
                    const refreshAlreadySatisfied = !!(
                        this.pagedBuildNeedsRefresh
                        && completedBuildSignature
                        && completedBuildSignature === this.getPagedLayoutSignature()
                    );
                    if (refreshAlreadySatisfied) {
                        this.pagedBuildNeedsRefresh = false;
                        if (this.progressPersistPendingAfterPagedBuild) {
                            this.progressPersistPendingAfterPagedBuild = false;
                            this.$nextTick(() => this.queuePersistProgress());
                        }
                        if (this.compactChromePagedBuildPending)
                            this.scheduleCompactChromeBuildPendingClear();
                        this.$nextTick(() => this.flushPendingReaderAnchorJump());
                    } else {
                        if (this.pagedBuildNeedsRefresh) {
                            this.pagedBuildNeedsRefresh = false;
                            this.updateScrollerViewport();
                        } else {
                            if (this.progressPersistPendingAfterPagedBuild) {
                                this.progressPersistPendingAfterPagedBuild = false;
                                this.$nextTick(() => this.queuePersistProgress());
                            }
                            if (this.compactChromePagedBuildPending)
                                this.scheduleCompactChromeBuildPendingClear();
                        }
                        this.$nextTick(() => this.flushPendingReaderAnchorJump());
                    }
                }
            }
        }
    }

    extractImageMap(parser) {
        const result = new Map();
        for (const node of parser.$$array('/binary')) {
            const attrs = (node.attrs() || {});
            const id = attrs.id;
            const contentType = this.normalizeBinaryType(attrs['content-type']);
            const src = readerContent.createReaderImageDataUrl(contentType, node.text());
            if (!id || !src)
                continue;

            const index = result.get(String(id))?.index ?? result.size;
            result.set(String(id), {index, src, width: 0, height: 0});
        }
        return result;
    }

    async prepareReaderImages(imageMap, loadJobId = this.readerLoadJobId) {
        const images = Array.from(imageMap.values());
        if (!images.length || loadJobId !== this.readerLoadJobId)
            return;

        const useHeaderParser = readerTextUtils.canUseReaderImageHeaderParser();
        const fallback = [];
        for (const image of images) {
            if (useHeaderParser) {
                const parsed = readerTextUtils.parseDataUrlImageDimensions(image.src);
                if (parsed && parsed.width > 0 && parsed.height > 0) {
                    image.width = parsed.width;
                    image.height = parsed.height;
                    image.pending = false;
                    continue;
                }
            }
            fallback.push(image);
        }

        if (!fallback.length || typeof Image === 'undefined' || loadJobId !== this.readerLoadJobId)
            return;

        if (!this.readerImageProbeCancels)
            this.readerImageProbeCancels = new Set();
        const cancels = this.readerImageProbeCancels;
        let cursor = 0;
        const workerCount = Math.min(6, fallback.length);
        const probeImage = (image) => new Promise((resolve) => {
            if (loadJobId !== this.readerLoadJobId) {
                resolve();
                return;
            }
            const probe = new Image();
            let settled = false;
            let timer = null;
            const finish = (timedOut = false, cancelled = false) => {
                if (settled)
                    return;
                settled = true;
                clearTimeout(timer);
                probe.onload = probe.onerror = null;
                cancels.delete(cancel);
                if (!cancelled && loadJobId === this.readerLoadJobId) {
                    image.width = probe.naturalWidth;
                    image.height = probe.naturalHeight;
                    image.pending = timedOut && (!image.width || !image.height);
                }
                resolve();
            };
            const cancel = () => finish(false, true);
            cancels.add(cancel);
            timer = setTimeout(() => finish(true), 3000);
            probe.onload = probe.onerror = () => finish();
            probe.src = image.src;
            if (probe.complete)
                finish();
        });

        await Promise.all(Array.from({length: workerCount}, async() => {
            while (cursor < fallback.length && loadJobId === this.readerLoadJobId) {
                const image = fallback[cursor++];
                await probeImage(image);
            }
        }));
    }

    createReaderImageHtml(image) {
        if (!image) return '';
        const {index, src, width, height, pending} = image;
        const anchor = image.slot != null ? `fb2-image-${image.slot}` : this.normalizeReaderImageAnchor(src.slice(0, 225));
        // Page layouts store the size and image reference. The visible page supplies the source.
        const dimensions = width && height
            ? ` data-reader-image-sized style="--reader-image-width:${width}px;--reader-image-ratio:${width / height}"`
            : (pending ? ' data-reader-image-pending' : '');
        return `<img data-reader-image="${index}" data-reader-image-anchor="${this.escapeHtml(anchor)}"${dimensions} class="reader-inline-image" alt="${image.slot != null ? '' : 'fb2-image'}">`;
    }

    hydrateReaderImages(html) {
        if (!this.readerImageSources.length) return html;
        return html.replace(/<img data-reader-image="(\d+)"/g, (tag, index) => {
            // The image source was validated while reading the FB2 binary.
            const src = this.readerImageSources[index];
            if (Number.isInteger(src)) return `${tag} data-reader-lazy="${src}"`;
            return src ? `${tag} src="${src}"` : tag;
        });
    }

    decodeReaderText(value = '') {
        const source = String(value || '');
        return source.includes('&') ? he.decode(source, {isAttributeValue: false}) : source;
    }

    escapeHtml(value = '') {
        const text = this.decodeReaderText(value);
        if (!/[&<>"']/.test(text))
            return text;
        return text
            .replace(/&/g, '&amp;')
            .replace(/</g, '&lt;')
            .replace(/>/g, '&gt;')
            .replace(/"/g, '&quot;')
            .replace(/'/g, '&#39;');
    }

    resolveReaderImage(attrs = {}, imageMap) {
        const href = attrs.href || attrs['l:href'] || attrs['xlink:href'] || '';
        const id = String(href || '').replace(/^#/, '').trim();
        if (!id)
            return null;

        return imageMap.get(id) || null;
    }

    resolveInternalReaderTarget(attrs = {}) {
        const href = String(attrs.href || attrs['l:href'] || attrs['xlink:href'] || '').trim();
        if (!href.startsWith('#'))
            return '';

        return href.replace(/^#/, '').trim();
    }

    resolveReaderNodeId(attrs = {}) {
        return String(attrs.id || attrs['xml:id'] || attrs['l:id'] || attrs.name || '').trim();
    }

    readerNodeIdAttribute(attrs = {}) {
        const nodeId = this.resolveReaderNodeId(attrs);
        return nodeId ? ` id="${this.escapeHtml(nodeId)}"` : '';
    }

    renderInlineNodes(nodes = [], imageMap) {
        const parts = [];

        for (const raw of nodes) {
            const type = raw && raw[0];
            if (type === 2 || type === 3) {
                parts.push(this.escapeHtml(raw[1] || ''));
                continue;
            }

            if (type !== 1)
                continue;

            const name = String(raw[1] || '').toLowerCase();
            const attrs = raw[2]?.length ? Object.fromEntries(raw[2]) : {};
            const children = raw[3] || [];

            if (name === 'strong') {
                parts.push(`<strong>${this.renderInlineNodes(children, imageMap)}</strong>`);
            } else if (name === 'emphasis') {
                parts.push(`<em>${this.renderInlineNodes(children, imageMap)}</em>`);
            } else if (name === 'style') {
                parts.push(`<span>${this.renderInlineNodes(children, imageMap)}</span>`);
            } else if (name === 'a') {
                const targetId = this.resolveInternalReaderTarget(attrs);
                const html = this.renderInlineNodes(children, imageMap);
                const idAttr = this.readerNodeIdAttribute(attrs);
                if (targetId) {
                    const safeTarget = this.escapeHtml(targetId);
                    const noteAttr = String(attrs.type || '').trim().toLowerCase() === 'note' ? ' data-reader-note' : '';
                    parts.push(`<a${idAttr} class="reader-inline-link reader-note-link" href="#${safeTarget}" data-reader-target="${safeTarget}"${noteAttr}>${html}</a>`);
                } else {
                    parts.push(`<span${idAttr} class="reader-inline-link">${html}</span>`);
                }
            } else if (name === 'image') {
                const image = this.createReaderImageHtml(this.resolveReaderImage(attrs, imageMap));
                if (image) parts.push(image);
            } else if (name === 'empty-line') {
                parts.push('<br>');
            } else {
                parts.push(this.renderInlineNodes(children, imageMap));
            }
        }

        return parts.join('');
    }

    renderTitleNode(raw, imageMap, context = {}) {
        const children = raw[3] || [];
        const lines = [];

        for (const child of children) {
            if (child && child[0] === 1 && String(child[1] || '').toLowerCase() === 'p') {
                const html = this.renderInlineNodes(child[3] || [], imageMap).trim();
                if (html)
                    lines.push(html);
            } else {
                const html = this.renderInlineNodes([child], imageMap).trim();
                if (html)
                    lines.push(html);
            }
        }

        const titleHtml = lines.join('<br>');
        if (!titleHtml)
            return '';

        if (context.sectionTitle) {
            const state = (context.state || {sectionIndex: 0});
            let item = null;
            if (context.contentsAnchor !== false) {
                item = this.contents[state.sectionIndex] || null;
                if (item)
                    state.sectionIndex++;
            }

            const idAttr = (item ? ` id="${item.id}"` : '');
            const level = Math.min(4, 2 + Math.max(0, context.depth || 0));
            return `<h${level}${idAttr} class="reader-anchored-heading reader-section-heading">${titleHtml}</h${level}>`;
        }

        return `<div class="reader-opening-title">${titleHtml}</div>`;
    }

    renderBlockNodes(nodes = [], imageMap, context = {}) {
        const parts = [];

        for (const raw of nodes) {
            const type = raw && raw[0];
            if (type === 2 || type === 3) {
                const text = this.escapeHtml(raw[1] || '').trim();
                if (text)
                    parts.push(`<p class="reader-paragraph">${text}</p>`);
                continue;
            }

            if (type !== 1)
                continue;

            const name = String(raw[1] || '').toLowerCase();
            const attrs = raw[2]?.length ? Object.fromEntries(raw[2]) : {};
            const children = raw[3] || [];

            if (name === 'section') {
                const idAttr = this.readerNodeIdAttribute(attrs);
                parts.push(`<section${idAttr} class="reader-section-block">${this.renderBlockNodes(children, imageMap, {
                    state: context.state,
                    depth: (context.depth || 0) + 1,
                    inSection: true,
                    contentsAnchor: context.contentsAnchor !== false,
                })}</section>`);
            } else if (name === 'title') {
                parts.push(this.renderTitleNode(raw, imageMap, {
                    state: context.state,
                    depth: Math.max(0, (context.depth || 0) - 1),
                    sectionTitle: !!context.inSection,
                    contentsAnchor: context.contentsAnchor !== false,
                }));
            } else if (name === 'p') {
                parts.push(`<p${this.readerNodeIdAttribute(attrs)} class="reader-paragraph">${this.renderInlineNodes(children, imageMap)}</p>`);
            } else if (name === 'subtitle') {
                parts.push(`<h4${this.readerNodeIdAttribute(attrs)} class="reader-subtitle">${this.renderInlineNodes(children, imageMap)}</h4>`);
            } else if (name === 'epigraph') {
                parts.push(`<blockquote${this.readerNodeIdAttribute(attrs)} class="reader-epigraph">${this.renderBlockNodes(children, imageMap, {
                    state: context.state,
                    depth: context.depth || 0,
                    inSection: false,
                    contentsAnchor: context.contentsAnchor !== false,
                })}</blockquote>`);
            } else if (name === 'text-author') {
                parts.push(`<div${this.readerNodeIdAttribute(attrs)} class="reader-epigraph-author">${this.renderInlineNodes(children, imageMap)}</div>`);
            } else if (name === 'poem') {
                parts.push(`<div${this.readerNodeIdAttribute(attrs)} class="reader-poem">${this.renderBlockNodes(children, imageMap, context)}</div>`);
            } else if (name === 'stanza') {
                parts.push(`<div${this.readerNodeIdAttribute(attrs)} class="reader-stanza">${this.renderBlockNodes(children, imageMap, context)}</div>`);
            } else if (name === 'cite') {
                parts.push(`<blockquote${this.readerNodeIdAttribute(attrs)} class="reader-cite">${this.renderBlockNodes(children, imageMap, context)}</blockquote>`);
            } else if (name === 'image') {
                const image = this.createReaderImageHtml(this.resolveReaderImage(attrs, imageMap));
                if (image) parts.push(`<div class="reader-image-block">${image}</div>`);
            } else if (name === 'empty-line') {
                parts.push('<div class="reader-empty-line"></div>');
            } else {
                const fallback = this.renderBlockNodes(children, imageMap, context);
                if (fallback)
                    parts.push(fallback);
            }
        }

        return parts.join('');
    }

    buildReaderAnnotationHtml(imageMap, annotationNodes = []) {
        if (!Array.isArray(annotationNodes) || !annotationNodes.length)
            return '';

        return this.renderBlockNodes(annotationNodes, imageMap, {
            state: {sectionIndex: 0},
            depth: 0,
            inSection: false,
            contentsAnchor: false,
        }).trim();
    }

    createReaderNotesAnchorId(parser) {
        const baseId = 'reader-book-notes';
        const usedIds = new Set();
        // Avoid allocating an XML wrapper for every paragraph and text node.
        const collect = nodes => {
            for (const raw of nodes) {
                if (raw[0] !== 1)
                    continue;
                if (raw[2]?.length) {
                    const id = this.resolveReaderNodeId(Object.fromEntries(raw[2]));
                    if (id.startsWith(baseId))
                        usedIds.add(id);
                }
                if (raw[3]?.length)
                    collect(raw[3]);
            }
        };
        collect(parser.rawNodes);

        let anchorId = baseId;
        let suffix = 2;
        while (usedIds.has(anchorId)) {
            anchorId = `${baseId}-${suffix}`;
            suffix += 1;
        }
        return anchorId;
    }

    buildReaderHtml(parser, imageMap = this.extractImageMap(parser)) {
        const parts = [];
        const state = {sectionIndex: 0};
        let notesAnchorId = '';

        for (const body of parser.$$array('/body')) {
            const attrs = (body.attrs() || {});
            const bodyName = String(attrs.name || '').trim().toLowerCase();
            const bodyNode = body.rawNodes[0] || null;
            const html = this.renderBlockNodes((bodyNode && bodyNode[3]) || [], imageMap, {
                state,
                depth: 0,
                inSection: false,
                contentsAnchor: bodyName !== 'notes',
            });

            if (bodyName === 'notes') {
                if (!String(html || '').trim())
                    continue;

                let anchorAttribute = '';
                if (!notesAnchorId) {
                    notesAnchorId = this.createReaderNotesAnchorId(parser);
                    anchorAttribute = ` id="${this.escapeHtml(notesAnchorId)}"`;
                }
                parts.push(`<section class="reader-notes"><h2${anchorAttribute}>Примечания</h2>${html}</section>`);
            } else {
                const commentsAttr = bodyName === 'comments' ? ' data-reader-comments' : '';
                parts.push(`<section class="reader-section"${commentsAttr}>${html}</section>`);
            }
        }

        this.readerNotesAnchorId = notesAnchorId;
        return parts.join('\n');
    }

    createFb2Parser(source = '') {
        if (source instanceof Fb2Parser)
            return source;

        if (Array.isArray(source))
            return new Fb2Parser(source);

        if (source && typeof source === 'object') {
            if (Array.isArray(source.rawNodes))
                return new Fb2Parser(source.rawNodes);

            // Some API responses already send parsed FictionBook root nodes.
            if (source[0] && Array.isArray(source[0]))
                return new Fb2Parser(source);
        }

        const parser = new Fb2Parser();
        parser.fromString(String(source || ''), {
            lowerCase: true,
        });
        return parser;
    }

    async applyReaderDocumentSource({
        book = {},
        fb2 = '',
        cover = '',
        lazyImages,
        contentVersion,
        stateResponse = {},
    } = {}) {
        const loadJobId = this.readerLoadJobId;
        const parser = this.createFb2Parser(fb2);
        const fb2Info = parser.bookInfo();
        this.readerLanguage = String(book.lang || fb2Info.titleInfo?.lang || 'ru');
        const authorFallback = ((fb2Info.titleInfo && fb2Info.titleInfo.author) ? fb2Info.titleInfo.author.join(', ') : '');

        this.title = this.decodeReaderText(book.title || (fb2Info.titleInfo && fb2Info.titleInfo.bookTitle) || 'Без названия');
        this.authorLine = this.decodeReaderText(book.author || authorFallback);
        this.seriesLine = this.decodeReaderText(book.series ? `${book.series}${book.serno ? ` #${book.serno}` : ''}` : '');
        if (stateResponse && stateResponse.preferences)
            this.applyReaderPreferences(stateResponse.preferences || {}, {persistLocal: true});
        this.coverSrc = cover || '';
        const coverSizePromise = this.loadCoverIntrinsicSize(this.coverSrc);
        const imageMap = this.extractImageMap(parser);
        await Promise.all([this.prepareReaderImages(imageMap, loadJobId), this.isPagedMode ? coverSizePromise : null]);
        if (loadJobId !== this.readerLoadJobId) return;
        if (Array.isArray(lazyImages) && lazyImages.length && contentVersion) {
            const uid = this.bookUid;
            const api = this.$root.api;
            this._lazyImages = new ReaderLazyImages((slot, signal) =>
                api.getReaderBook(uid, {signal, image: {version: contentVersion, slot}}));
            lazyImages.forEach(({id, width, height}, slot) => {
                if (!id || imageMap.has(id)) return;
                const sized = Number.isInteger(width) && width > 0 && width <= 65536
                    && Number.isInteger(height) && height > 0 && height <= 65536;
                imageMap.set(id, {index: imageMap.size, slot, width: sized ? width : 640, height: sized ? height : 480});
            });
        }
        this.readerImageSources = Array.from(imageMap.values(), image => image.slot ?? image.src);
        this.readerAnnotationHtml = this.hydrateReaderImages(this.buildReaderAnnotationHtml(
            imageMap,
            (fb2Info.titleInfo && fb2Info.titleInfo.annotation) || []
        ));
        this.contents = this.sanitizeContents(this.extractReaderContents(parser));
        this.readerHtml = this.buildReaderHtml(parser, imageMap);
        this.pagedDocumentDigest = null;
        this.documentSearchText = readerTextUtils.createDocumentSearchText(this.readerHtml);

        const emptyProgress = {percent: 0, sectionId: '', pageIndex: 0, textOffset: -1, textSnippet: '', updatedAt: ''};
        const progressResetAt = String((stateResponse && stateResponse.progressResetAt) || '').trim();
        const progressGeneration = Math.max(0, parseInt(stateResponse && stateResponse.progressGeneration, 10) || 0);
        this.readerProgressGeneration = progressGeneration;
        const stateProgress = this.readerProgressAfterReset(
            Object.assign({}, emptyProgress, (stateResponse && stateResponse.progress) || {}),
            progressResetAt,
            progressGeneration,
        ) || Object.assign({}, emptyProgress);
        const serverProgress = this.normalizeReaderProgress(stateProgress);
        this.savedPercent = serverProgress.percent;
        this.seriesBook = book.series && !this.isStandaloneMode ? {series:book.series, serno:book.serno} : null;
        this.readerProgressRevision = Number(stateProgress.revision) || 0;
        const emptyOnServer = !this.isStandaloneMode && stateResponse?.progressGeneration != null &&
            !stateProgress.updatedAt && !serverProgress.revision && !this.hasReaderProgressPlace(stateProgress);
        const profileProgress = emptyOnServer ? null : this.readerProgressAfterReset(this.getCurrentProfileBookProgress(), progressResetAt, progressGeneration);
        const storedProgress = this.readStoredReaderProgress();
        const checkRevision = serverProgress.revision > 0 || (emptyOnServer && storedProgress?.revision > 0);
        const usableStoredProgress = checkRevision && Number(storedProgress && storedProgress.revision) !== serverProgress.revision
            ? null : this.readerProgressAfterReset(storedProgress, progressResetAt, progressGeneration);
        if (storedProgress && !usableStoredProgress)
            this.clearStoredReaderProgress(this.bookUid);
        let restoredProgress = this.hasReaderProgressPlace(stateProgress)
            ? stateProgress
            : this.mergeReaderProgress(stateProgress, profileProgress);
        restoredProgress = this.mergeReaderProgress(restoredProgress, usableStoredProgress, {
            preferSecondaryRecentForward: true,
        });
        this.progress = restoredProgress;
        this.pendingReaderProgressUpload = this.shouldUploadRestoredReaderProgress(serverProgress, restoredProgress);
        this.bookmarks = Array.isArray(stateResponse && stateResponse.bookmarks) ? stateResponse.bookmarks : [];
        this.currentSectionId = String(this.progress.sectionId || '').trim();
        this.restorePending = true;
        this.currentPageIndex = 0;
        this.readerNoteReturnPoint = null;

        this.$root.setAppTitle(this.title);
    }

    getCurrentProfileBookProgress() {
        if (!this.bookUid)
            return null;

        const current = this.config.currentUserProfile || {};
        const items = Array.isArray(current.currentReading) ? current.currentReading : [];
        const item = items.find((row) => String(row.bookUid || '').trim() === this.bookUid);
        if (!item)
            return null;

        return {
            percent: Number(item.percent || 0) || 0,
            sectionId: String(item.sectionId || '').trim(),
            pageIndex: Number(item.pageIndex || 0) || 0,
            updatedAt: String(item.updatedAt || '').trim(),
        };
    }

    cancelReaderLoad() {
        this.documentSearchText?.stop();
        this._lazyImages?.disconnect();
        this.clearPagedOrientation();
        this.readerLoadJobId++;
        this.readerRequestController?.abort();
        this.readerRequestController = null;
        if (this.readerImageProbeCancels) {
            for (const cancel of Array.from(this.readerImageProbeCancels))
                cancel();
            this.readerImageProbeCancels.clear();
        }
        this.pagedBuildJobId++;
        this.pagedBuildNeedsRefresh = false;
        this.loading = false;
        this.bookPreparing = false;
        this.loadingMessage = '';
    }

    async loadReader() {
        if (!this.readerSourceKey) return;
        this.scanDocument = null;
        this.documentSearchText?.stop();
        this._pagedHighlightBaseOffsetsCache = null;
        this._lazyImages?.disconnect();
        this._lazyImages = null;
        this.clearPagedOrientation();
        const loadJobId = ++this.readerLoadJobId;
        this.readerRequestController?.abort();
        this.readerRequestController = null;
        if (this.readerImageProbeCancels) {
            for (const cancel of Array.from(this.readerImageProbeCancels))
                cancel();
            this.readerImageProbeCancels.clear();
        }
        const bookUid = this.bookUid;
        // Invalidate queued/in-flight pagination from the previous source before
        // replacing readerHtml and the shared measurement DOM.
        this.pagedBuildJobId += 1;
        this.pagedBuildNeedsRefresh = false;
        this.pagedLayoutSignature = '';
        this.committedPagedContentSize = null;
        this.pagedLayoutCache.clear();
        this.pagesStreaming = false;
        this.previewPageTurned = false;
        this.pendingStreamPage = null;
        this.progressPersistPendingAfterPagedBuild = false;
        this.compactChromePagedBuildPending = false;
        this.compactChromeAwaitingCalibration = false;
        this.compactChromeTransitionId += 1;
        this.dynamicBottomClipCompensationCompact = 0;
        this.dynamicBottomClipCompensationRegular = 0;
        this.bottomClipCompensationGeometryKey = '';
        this.bottomClipCompensationPendingKey = '';
        this.bottomClipCompensationByGeometry.clear();
        this.bottomClipCalibrationAttemptsByGeometry.clear();
        this.resetBottomClipCalibrationSample();
        this.bottomClipGeometryChangedAt = 0;
        this.bottomClipViewportActivityAt = 0;
        this.bottomClipPageActivityAt = 0;
        this.pagedCommittedCalibrationKey = '';
        this.pagedCommittedCalibrationAt = 0;
        this.pagedCommittedCalibrationGeneration = 0;
        this.bottomClipCalibrationPending = true;
        this.cancelCompactChromeBuildPendingClear();
        this.clearCompactChromeStatusHold();
        if (this.bottomCalibrationFrame) {
            cancelAnimationFrame(this.bottomCalibrationFrame);
            this.bottomCalibrationFrame = 0;
        }
        if (this.bottomCalibrationTimer) {
            clearTimeout(this.bottomCalibrationTimer);
            this.bottomCalibrationTimer = null;
        }
        await this.applyStoredReaderPreferences();
        if (loadJobId !== this.readerLoadJobId || !this.readerSourceKey) return;
        if (!this.bookUid && !this.isStandaloneMode) {
            await this.loadReaderHome();
            return;
        }

        const api = this.$root.api;
        if (!api && !this.isStandaloneMode) {
            this.error = 'Читалка ещё не готова. Попробуйте открыть книгу ещё раз.';
            return;
        }

        this.loading = true;
        this.loadingMessage = this.uiText.loadingFetch;
        this.bookPreparing = false;
        this.error = '';
        this.readerHtml = '';
        this.readerImageSources = [];
        this.readerAnnotationHtml = '';
        this.readerNotesAnchorId = '';
        this.readerPageFootnotes.clear();
        this.documentSearchText = null;
        this.seriesBook = null;
        this.contents = [];
        this.bookmarks = [];
        this.currentPlacesTab = 'progress';
        this.currentSectionId = '';
        this.restorePending = false;
        this.restoreFromSavedProgress = false;
        this.pendingReflowAnchor = null;
        this.stableReaderReflowAnchor = null;
        this.reflowPageStartOverride = null;
        this.controlsOpen = false;
        this.contentsDialogOpen = false;
        this.contentsPanelView = 'contents';
        this.bookmarksDialogOpen = false;
        this.helpDialogOpen = false;
        this.bookmarkComposerOpen = false;
        this.inlineContentsVisible = false;
        this.chromeHidden = false;
        this.readerMetaExpanded = false;

        try {
            await this.afterLayoutRefreshPaint();
            if (loadJobId !== this.readerLoadJobId)
                return;

        this.loadingMessage = this.uiText.loadingParse;
        await this.afterLayoutRefreshPaint();
        if (loadJobId !== this.readerLoadJobId)
            return;

        if (this.isStandaloneMode) {
                const source = (this.standaloneSource || {});
                const book = Object.assign({}, source.book || {}, {
                    title: source.title || source.book?.title || '',
                    author: source.author || source.book?.author || '',
                    series: source.series || source.book?.series || '',
                    serno: source.serno || source.book?.serno || 0,
                });

                await this.applyReaderDocumentSource({
                    book,
                    fb2: source.fb2 || '',
                    cover: source.cover || '',
                    stateResponse: (source.stateResponse || {}),
                });
            } else {
                const controller = new AbortController();
                this.readerRequestController = controller;
                const {signal} = controller;
                let bookResponse, stateResponseRaw;
                try {
                    [bookResponse, stateResponseRaw] = await Promise.all([
                        api.getReaderBook(bookUid, {signal, lazyImages: typeof IntersectionObserver === 'function'}),
                        api.getReaderState(bookUid, {signal, suppressProfileLogin: true}).catch(() => null),
                    ]);
                } finally {
                    if (this.readerRequestController === controller)
                        this.readerRequestController = null;
                    controller.abort();
                }
                if (loadJobId !== this.readerLoadJobId) return;
                const stateResponse = (stateResponseRaw || {preferences: {}, progress: {}});

                // The FB2 tree is only needed to build the reader HTML. Keeping it
                // in Vue state proxies every paragraph and retains both copies.
                const info = bookResponse?.bookInfo || {};
                if (this.config.scanReaderEnabled && /^(pdf|djvu?|zip)$/i.test(info.book?.ext)) {
                    this.scanDocument = {key: this.readerSourceKey, uid: bookUid, userId: this.currentUserId,
                        book: info.book, state: stateResponseRaw};
                    this.loading = false;
                    return;
                }
                if (!info.fb2)
                    throw new Error('Для этой книги недоступна подготовка текста для чтения.');

                await this.applyReaderDocumentSource({
                    book: (info.book || {}),
                    fb2: info.fb2 || '',
                    cover: info.cover || '',
                    lazyImages: info.lazyImages,
                    contentVersion: info.contentVersion,
                    stateResponse,
                });
            }
            if (loadJobId !== this.readerLoadJobId)
                return;

            this.loading = false;
            this.bookPreparing = true;
            this.loadingMessage = this.uiText.loadingPages;
            this.pagedPages = [];
            {
                const savedPageIndex = Number(this.progress && this.progress.pageIndex);
                this.currentPageIndex = (Number.isFinite(savedPageIndex) && savedPageIndex > 0)
                    ? Math.max(0, Math.round(savedPageIndex))
                    : 0;
            }

            await this.$nextTick();
            await this.afterLayoutRefreshPaint();
            if (loadJobId !== this.readerLoadJobId)
                return;
            this.attachScrollerObserver();
            if (this.isPagedMode) {
                let initialBuildCommitted = false;
                for (let attempt = 0; attempt < 3 && !initialBuildCommitted; attempt += 1) {
                    const initialBuildJobId = ++this.pagedBuildJobId;
                    if (!await this.waitForPagedBuildIdle(2400))
                        throw new Error('Не удалось завершить предыдущую разбивку страниц.');
                    await this.waitForStablePagedStage();
                    if (
                        loadJobId !== this.readerLoadJobId
                        || initialBuildJobId !== this.pagedBuildJobId
                    )
                        return;
                    initialBuildCommitted = await this.buildPagedPagesChunked(initialBuildJobId);
                    if (
                        loadJobId !== this.readerLoadJobId
                        || initialBuildJobId !== this.pagedBuildJobId
                    )
                        return;
                    if (!initialBuildCommitted) {
                        if (this.pagesStreaming) {
                            this.pagesStreaming = false;
                            this.previewPageTurned = false;
                            this.pendingStreamPage = null;
                            this.pagedPages = [];
                        }
                        await this.waitForAnimationFrames(2);
                    }
                }
                if (!initialBuildCommitted)
                    throw new Error('Геометрия страницы не стабилизировалась.');
                if (this.pendingStreamPage !== null && this.pendingStreamPage < this.pagedPages.length)
                    this.setCurrentPagedPage(this.pendingStreamPage, true);
                if (this.previewPageTurned) this.restorePending = false;
                else if (this.hasReaderProgressPlace(this.progress)) this.restorePending = true;
                this.restoreFromSavedProgress = this.restorePending;
                if (!this.restorePending)
                    this.syncPagedProgress(this.previewPageTurned);
                if (this.bottomClipCalibrationPending)
                    this.scheduleBottomClipCalibration();
            } else {
                this.updateScrollerViewport();
                await this.waitForAnimationFrames(2);
            }
            await this.waitForAnimationFrames(2);
            if (loadJobId !== this.readerLoadJobId)
                return;
            this.restoreProgress();
            if (this.pendingReaderProgressUpload) {
                this.pendingReaderProgressUpload = false;
                this.queuePersistProgress();
            }
            await this.waitForAnimationFrames(2);
        } catch (e) {
            if (loadJobId === this.readerLoadJobId)
                this.error = e.message;
        } finally {
            if (loadJobId === this.readerLoadJobId && !this.scanDocument) {
                this.loading = false;
                this.bookPreparing = false;
                this.pagesStreaming = false;
                this.previewPageTurned = false;
                this.pendingStreamPage = null;
                this.loadingMessage = '';
                if (!this.error) this.documentSearchText?.schedule();
                this.captureStableReaderStatus(true);
                if (this.isPagedMode && this.bottomClipCalibrationPending)
                    this.scheduleBottomClipCalibration();
            }
        }
    }

    restoreProgress() {
        if (!this.restorePending || !this.$refs.scroller)
            return;

        const restoreFromSavedProgress = !!this.restoreFromSavedProgress;
        if (this.isPagedMode) {
            const layoutSignature = this.getPagedLayoutSignature();
            if (
                this.pagedBuildInProgress
                || this.pagedViewportFrame
                || !this.pagedPages.length
                || (!restoreFromSavedProgress && layoutSignature && layoutSignature !== this.pagedLayoutSignature)
            ) {
                this.updateScrollerViewport();
                this.scheduleRestoreProgressRetry();
                return;
            }
        }

        this.restorePending = false;
        this.restoreFromSavedProgress = false;
        if (restoreFromSavedProgress)
            this.pendingReflowAnchor = null;
        else if (this.restorePendingReflowAnchor())
            return;
        const scroller = this.$refs.scroller;

        if (this.isPagedMode && this.restoreSavedPagedLocation()) return;

        // A section covers many screens. Keep its heading as a fallback for
        // old bookmarks that have no position within the book.
        if (!this.isPagedMode && this.progress.percent > 0) {
            const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
            let top = maxScroll * this.progress.percent;
            const root = this.$refs.readerHtml;
            if (root && this.progress.textSnippet && this.progress.percent < 1) {
                const position = readerTextUtils.findReaderTextPositionByDocumentSnippet(root, this.progress.textSnippet, true);
                if (position) {
                    const range = document.createRange();
                    range.setStart(position.node, position.offset);
                    range.setEnd(position.node, Math.min(position.offset + 1, position.node.length));
                    const rect = range.getBoundingClientRect();
                    const textTop = scroller.scrollTop + rect.top - scroller.getBoundingClientRect().top;
                    // Keep the exact pixel position unless a layout change moved the line.
                    if (rect.height && Math.abs(textTop - top) > readerTextUtils.scrollLineHeight(root))
                        top = Math.max(0, textTop - 2);
                }
            }
            scroller.scrollTop = top;
            this.updateCurrentSectionFromScroll();
            return;
        }

        if (this.progress.sectionId) {
            const target = scroller.querySelector(`#${this.escapeCssId(this.progress.sectionId)}`);
            if (target) {
                if (this.isPagedMode)
                    this.setPagedScroll(this.getPagedOffset(target));
                else
                    scroller.scrollTop = Math.max(0, target.offsetTop - 18);
                this.updateCurrentSectionFromScroll();
                return;
            }
        }

        if (this.isPagedMode) {
            const pageIndex = Math.round((this.totalPagedLogicalPages - 1) * (Number(this.progress.percent || 0) || 0));
            this.setCurrentPagedPage(pageIndex, false);
        } else {
            scroller.scrollTop = 0;
            this.updateCurrentSectionFromScroll();
        }
    }

    restoreSavedPagedLocation() {
        const savedPageIndex = Number(this.progress.pageIndex);
        const textOffset = Number(this.progress.textOffset);
        const textSnippet = String(this.progress.textSnippet || '').trim();
        if ((Number.isFinite(textOffset) && textOffset >= 0) || textSnippet) {
            const textPageIndex = this.findPagedPageIndexByReaderTextAnchor(textSnippet, textOffset, savedPageIndex);
            if (textPageIndex >= 0) {
                this.setCurrentPagedRestorePage(textPageIndex, {
                    textSnippet,
                    textOffset,
                });
                return true;
            }
        }
        const progressPercent = Number(this.progress.percent || 0) || 0;
        if (progressPercent > 0 && progressPercent < 1 && this.totalPagedLogicalPages > 1) {
            this.setCurrentPagedPage(Math.round((this.totalPagedLogicalPages - 1) * progressPercent), false);
            return true;
        }
        if (Number.isFinite(savedPageIndex) && savedPageIndex > 0) {
            this.setCurrentPagedPage(savedPageIndex, false);
            return true;
        }
        if (this.progress.sectionId) {
            const page = this.getPageIndexForSection(this.progress.sectionId);
            if (page >= 0) {
                this.setCurrentPagedPage(page, false);
                return true;
            }
        }
        return false;
    }

    scheduleRestoreProgressRetry() {
        if (!this.restorePending || typeof window === 'undefined')
            return;
        if (this.restoreProgressFrame)
            cancelAnimationFrame(this.restoreProgressFrame);

        this.restoreProgressFrame = requestAnimationFrame(() => {
            this.restoreProgressFrame = 0;
            this.$nextTick(() => {
                if (!this.restorePending)
                    return;
                requestAnimationFrame(() => this.restoreProgress());
            });
        });
    }

    setCurrentPagedRestorePage(index = 0, anchor = null) {
        if (!this.isPagedMode)
            return;

        const rawIndex = Math.max(0, Math.min(this.totalPagedLogicalPages - 1, Math.round(Number(index || 0) || 0)));
        if (this.isDualPagedSpread) {
            const previousIndex = this.currentPageIndex;
            this.pageTurnDirection = (rawIndex < this.currentPageIndex ? -1 : 1);
            this.currentPageIndex = rawIndex;
            if (rawIndex !== previousIndex) {
                this.bottomClipPageActivityAt = Date.now();
                this.resetBottomClipCalibrationSample();
            }
            this.setReflowPageStartOverride(rawIndex, anchor);
            this.syncPagedProgress(false);
            return;
        }

        this.setReflowPageStartOverride(rawIndex, anchor);
        this.setCurrentPagedPage(rawIndex, false);
    }

    getPagedOffset(target) {
        if (!this.$refs.scroller || !target)
            return 0;

        const scroller = this.$refs.scroller;
        const scrollerRect = scroller.getBoundingClientRect();
        const targetRect = target.getBoundingClientRect();
        const rawOffset = Math.max(0, (
            this.isHorizontalPaged
                ? scroller.scrollLeft + (targetRect.left - scrollerRect.left)
                : scroller.scrollTop + (targetRect.top - scrollerRect.top)
        ));
        const {pageOffsets, maxScroll} = this.pagedMetrics;
        const pageIndex = Math.max(0, Math.floor(rawOffset / Math.max(1, this.pagedMetrics.pageSize)));
        const snappedOffset = (pageOffsets[pageIndex] !== undefined ? pageOffsets[pageIndex] : 0);

        return Math.max(0, Math.min(maxScroll, snappedOffset));
    }

    updateCurrentSectionFromScroll() {
        if (!this.$refs.scroller || !this.contents.length)
            return;

        if (this.isPagedMode) {
            const currentPage = this.pagedPages[this.currentPagedPageIndex] || null;
            const activeId = String((currentPage && currentPage.sectionId) || '').trim();
            this.currentSectionId = activeId || (this.contents[0] ? this.contents[0].id : '');
            return;
        }

        const scroller = this.$refs.scroller;
        let activeId = this.currentSectionId;
        for (const item of this.contents) {
            const target = scroller.querySelector(`#${this.escapeCssId(item.id)}`);
            if (!target)
                continue;

            if (target.offsetTop - scroller.scrollTop <= 80) {
                activeId = item.id;
            } else {
                break;
            }
        }

        this.currentSectionId = activeId || (this.contents[0] ? this.contents[0].id : '');
    }

    onScroll() {
        if (this.loading || this.restorePending || !this.readerActive || !this.$refs.scroller)
            return;

        if (this.isPagedMode)
            return;

        const scroller = this.$refs.scroller;
        const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
        const currentScroll = scroller.scrollTop;
        const percent = (maxScroll > 0 ? currentScroll / maxScroll : 0);
        this.updateCurrentSectionFromScroll();
        this.progress = Object.assign({}, this.progress, {
            percent,
            sectionId: this.currentSectionId || '',
            pageIndex: 0,
            textOffset: -1,
            textSnippet: percent > 0 && percent < 1
                ? readerTextUtils.visibleScrollSnippet(scroller, this.$refs.readerHtml) : '',
            updatedAt: new Date().toISOString(),
        });
        this.writeStoredReaderProgress();
        this.saveProgressDebounced();
    }

    isReaderTapInteractiveTarget(target = null) {
        return !!(
            target
            && target.closest
            && target.closest('button, a, input, textarea, select, .q-btn, .reader-dialog')
        );
    }

    handleReaderTap(event) {
        if (
            Date.now() < (Number(this.suppressSyntheticReaderClickUntil || 0) || 0)
            && !this.isReaderTapInteractiveTarget(event && event.target)
        ) {
            if (event && event.cancelable)
                event.preventDefault();
            if (event && typeof event.stopPropagation === 'function')
                event.stopPropagation();
            return;
        }

        this.activateReaderTap(event);
    }

    activateReaderTap(event) {
        if (!event || !this.$refs.scroller)
            return;

        if (this.isCompactLayout && this.controlsOpen) {
            event.preventDefault();
            event.stopPropagation();
            this.toggleControls();
            return;
        }

        const target = event.target;
        const highlightMark = (target && target.closest)
            ? target.closest('mark.reader-highlight[data-bookmark-id]')
            : null;
        if (highlightMark && this.$refs.page && this.$refs.page.contains(highlightMark)) {
            const selectionText = (window.getSelection ? window.getSelection().toString().trim() : '');
            if (!selectionText) {
                const bookmarkId = String(highlightMark.dataset.bookmarkId || '').trim();
                const found = this.bookmarks.find((item) => item && item.id === bookmarkId);
                if (found) {
                    event.preventDefault();
                    event.stopPropagation();
                    this.editBookmark(found);
                    return;
                }
            }
        }

        const noteLink = this.getReaderInternalLink(target);
        if (noteLink) {
            event.preventDefault();
            event.stopPropagation();
            this.followReaderLink(noteLink);
            return;
        }

        if (this.footnotePopup.visible) {
            this.closeFootnotePopup();
            return;
        }

        if (this.isReaderTapInteractiveTarget(target))
            return;

        const selection = (window.getSelection ? window.getSelection().toString().trim() : '');
        if (selection)
            return;
        const consumeCompactTap = () => {
            if (this.isCompactLayout && event.cancelable)
                event.preventDefault();
        };

        const rect = this.$refs.scroller.getBoundingClientRect();
        const relX = (event.clientX - rect.left) / rect.width;
        const relY = (event.clientY - rect.top) / rect.height;
        if (this.isPagedMode) {
            const useHorizontalTapZones = this.isCompactLayout || this.isHorizontalPaged;
            if (useHorizontalTapZones) {
                if (relX <= 0.22) {
                    consumeCompactTap();
                    this.goToRelativePage(-1);
                    return;
                }
                if (relX >= 0.78) {
                    consumeCompactTap();
                    this.goToRelativePage(1);
                    return;
                }
            } else {
                if (relY <= 0.22) {
                    consumeCompactTap();
                    this.goToRelativePage(-1);
                    return;
                }
                if (relY >= 0.78) {
                    consumeCompactTap();
                    this.goToRelativePage(1);
                    return;
                }
            }
        }
        const isCenterTap = (relX >= 0.18 && relX <= 0.82 && relY >= 0.18 && relY <= 0.82);
        if (!isCenterTap)
            return;

        consumeCompactTap();
        this.toggleCompactChromeVisibility();
    }

    handleReaderWheel(event) {
        if (!this.isPagedMode || !this.$refs.scroller || !event)
            return;

        const delta = (this.isHorizontalPaged ? (Number(event.deltaX || 0) || Number(event.deltaY || 0)) : Number(event.deltaY || 0));
        if (Math.abs(delta) < 8)
            return;

        event.preventDefault();
        this.goToRelativePage(delta > 0 ? 1 : -1);
    }

    handleGlobalKeydown(event) {
        if (!event || this.selectionLookup)
            return;

        const target = event.target;
        const tagName = String((target && target.tagName) || '').toLowerCase();
        const isTypingField = (
            (target && target.isContentEditable)
            || ['input', 'textarea', 'select'].includes(tagName)
            || (target && target.closest && target.closest('.q-dialog'))
        );
        if (isTypingField)
            return;

        if (!this.$route || !String(this.$route.path || '').startsWith('/reader'))
            return;

        const key = String(event.key || '');
        if (key === 'Escape') {
            if (this.footnotePopup.visible) {
                event.preventDefault();
                this.closeFootnotePopup();
                return;
            }
            if (this.selectionToolbar.visible) {
                event.preventDefault();
                this.dismissSelectionToolbar();
                return;
            }
            if (this.searchDialogOpen) {
                event.preventDefault();
                this.searchDialogOpen = false;
                return;
            }
            if (this.helpDialogOpen) {
                event.preventDefault();
                this.helpDialogOpen = false;
                return;
            }
            if (this.contentsDialogOpen) {
                event.preventDefault();
                if (this.contentsPanelView === 'annotation')
                    this.showContentsList();
                else
                    this.closeContentsDialog();
                return;
            }
            if (this.bookmarksDialogOpen) {
                event.preventDefault();
                this.bookmarksDialogOpen = false;
                return;
            }
            if (this.controlsOpen) {
                event.preventDefault();
                this.toggleControls();
                return;
            }
            if (this.bookUid) {
                event.preventDefault();
                this.setReaderChromeHidden(!this.readerChromeHidden);// no await
                return;
            }
            return;
        }

        if ((event.ctrlKey || event.metaKey) && key.toLowerCase() === 'f' && this.isPagedMode) {
            event.preventDefault();
            this.searchDialogOpen = true;
            return;
        }

        if (key === '?' && !event.ctrlKey && !event.altKey && !event.metaKey) {
            event.preventDefault();
            this.toggleHelpDialog();
            return;
        }

        if (this.helpDialogOpen || event.defaultPrevented
            || target?.closest?.('button, a, [role="button"], [role="link"], [role="textbox"], [role="slider"]'))
            return;

        const action = shortcut(this.currentUserId, event);
        if (action) {
            if (event.repeat && !['next','back'].includes(action)) return;
            event.preventDefault();
            switch (action) {
                case 'next': this.goToRelativePage(1); break;
                case 'back': this.goToRelativePage(-1); break;
                case 'contents': this.toggleContentsDialog(); break;
                case 'search': this.toggleSearchDialog(); break;
                case 'bookmarks': this.toggleBookmarksDialog(); break;
                case 'fullscreen': this.toggleFullscreen(); break;
                case 'audio': if (this.canUseReaderAudio) this.openReaderAudio(); break;
            }
            return;
        }
        if (key === ' ' || key === 'Spacebar' || key === 'PageDown' || key === 'PageUp') {
            event.preventDefault();
            const back = key === 'PageUp' || (key !== 'PageDown' && event.shiftKey);
            this.goToRelativePage(back ? -1 : 1);
            return;
        }

        if (!this.isPagedMode)
            return;

        const nextKeys = ['ArrowRight', 'ArrowDown'];
        const prevKeys = ['ArrowLeft', 'ArrowUp'];

        if (nextKeys.includes(key)) {
            event.preventDefault();
            this.goToRelativePage(1);
            return;
        }

        if (prevKeys.includes(key)) {
            event.preventDefault();
            this.goToRelativePage(-1);
        }
    }

    handleReaderTouchStart(event) {
        if ((!this.isCompactLayout && !this.isPagedMode) || !event || !event.touches || event.touches.length !== 1)
            return;

        const touch = event.touches[0];
        this.touchStartPoint = {
            x: Number(touch.clientX || 0) || 0,
            y: Number(touch.clientY || 0) || 0,
            startedAt: Date.now(),
        };
    }

    handleReaderTouchEnd(event) {
        if ((!this.isCompactLayout && !this.isPagedMode) || !this.touchStartPoint || !event || !event.changedTouches || !event.changedTouches.length)
            return;

        const touch = event.changedTouches[0];
        const deltaX = (Number(touch.clientX || 0) || 0) - this.touchStartPoint.x;
        const deltaY = (Number(touch.clientY || 0) || 0) - this.touchStartPoint.y;
        const touchDurationMs = Math.max(0, Date.now() - (Number(this.touchStartPoint.startedAt || 0) || Date.now()));
        this.touchStartPoint = null;

        const swipeThreshold = 36;
        const tapThreshold = (this.isCompactLayout && this.isPagedMode ? swipeThreshold : 12);
        const absX = Math.abs(deltaX);
        const absY = Math.abs(deltaY);
        if (absX < tapThreshold && absY < tapThreshold) {
            if (!this.isCompactLayout || touchDurationMs > 420 || this.isReaderTapInteractiveTarget(event.target))
                return;

            const selection = (window.getSelection ? window.getSelection().toString().trim() : '');
            if (selection)
                return;

            if (event.cancelable)
                event.preventDefault();
            this.activateReaderTap({
                target: event.target,
                clientX: Number(touch.clientX || 0) || 0,
                clientY: Number(touch.clientY || 0) || 0,
                cancelable: false,
                preventDefault: () => {},
                stopPropagation: () => {
                    if (typeof event.stopPropagation === 'function')
                        event.stopPropagation();
                },
            });
            this.suppressSyntheticReaderClickUntil = Date.now() + 700;
            return;
        }

        if (!this.isPagedMode)
            return;
        if (absX < swipeThreshold && absY < swipeThreshold)
            return;

        if (absX >= absY) {
            this.goToRelativePage(deltaX < 0 ? 1 : -1);
            return;
        }

        this.goToRelativePage(deltaY < 0 ? 1 : -1);
    }

    handleReaderTouchCancel() {
        this.touchStartPoint = null;
    }

    jumpToContent(id = '') {
        this.clearPendingReaderNavigationRestore({clearNoteReturn: true});
        this.closeContentsDialog();
        this.chromeHidden = false;
        if (!id)
            return;

        this.$nextTick(() => {
            this.currentSectionId = id;
            if (this.isPagedMode) {
                const pageIndex = this.getPageIndexForSection(id);
                this.setCurrentPagedPage((pageIndex >= 0 ? pageIndex : 0), true);
                return;
            }

            if (!this.$refs.scroller)
                return;

            const scroller = this.$refs.scroller;
            const target = scroller.querySelector(`#${this.escapeCssId(id)}`);
            if (!target)
                return;

            const top = Math.max(0, target.offsetTop - 18);
            scroller.scrollTo({top, behavior: 'smooth'});
        });
    }

    readerHtmlHasAnchor(id = '') {
        const safeId = String(id || '').trim();
        if (!safeId || !this.readerHtml || typeof document === 'undefined')
            return false;

        const host = document.createElement('div');
        host.innerHTML = this.readerHtml;
        return !!host.querySelector(`#${this.escapeCssId(safeId)}`);
    }

    handleReaderAnnotationClick(event) {
        const root = event && event.currentTarget;
        const link = event && event.target && event.target.closest
            ? event.target.closest('a[href], .reader-note-link')
            : null;
        if (!root || !link || !root.contains(link))
            return;

        const targetId = this.getReaderLinkTarget(link);
        if (!targetId)
            return;

        event.preventDefault();
        event.stopPropagation();
        const escapedId = this.escapeCssId(targetId);
        const readerTarget = this.$refs && this.$refs.scroller
            ? this.$refs.scroller.querySelector(`#${escapedId}`)
            : null;
        const readerPageIndex = this.isPagedMode ? this.findPagedPageIndexByAnchor(targetId) : -1;
        if (readerTarget || readerPageIndex >= 0 || this.readerHtmlHasAnchor(targetId)) {
            this.jumpToReaderAnchor(targetId, {
                returnPoint: this.captureReaderNoteReturnPoint(),
            });
            return;
        }

        const annotationTarget = root.querySelector(`#${escapedId}`);
        if (annotationTarget && typeof annotationTarget.scrollIntoView === 'function')
            annotationTarget.scrollIntoView({behavior: 'smooth', block: 'start'});
    }

    captureReaderNoteReturnPoint() {
        const scroller = (this.$refs ? this.$refs.scroller : null);
        return {
            paged: !!this.isPagedMode,
            pageIndex: this.currentPageIndex,
            spreadPageIndex: this.currentPagedPageIndex,
            pagedStep: this.pagedStep,
            scrollTop: scroller ? Math.max(0, scroller.scrollTop || 0) : 0,
            sectionId: String(this.currentSectionId || '').trim(),
        };
    }

    getReaderLinkTarget(link = null) {
        if (!link)
            return '';

        const dataTarget = String(link.getAttribute('data-reader-target') || '').trim();
        if (dataTarget)
            return dataTarget;

        const href = String(link.getAttribute('href') || '').trim();
        const hashIndex = href.lastIndexOf('#');
        if (hashIndex < 0)
            return '';

        const rawTarget = href.slice(hashIndex + 1).trim();
        if (!rawTarget)
            return '';

        try {
            return decodeURIComponent(rawTarget);
        } catch(e) {
            return rawTarget;
        }
    }

    followReaderLink(link) {
        const target = this.getReaderLinkTarget(link);
        const footnotes = link.closest('.reader-page-content')?.nextElementSibling;
        if (footnotes?.matches('.reader-page-footnotes')) {
            const note = Array.from(footnotes.children).find(item => item.dataset.readerFootnote === target);
            if (note) {
                note.focus({preventScroll: true});
                return;
            }
        }
        if (target && !this.readerPageFootnotes.size && this.$refs && this.$refs.readerHtml)
            this.indexReaderPageFootnotes(this.$refs.readerHtml);
        const popupHtml = target ? this.readerPageFootnotes.get(target) : '';
        if (popupHtml) {
            this.dismissSelectionToolbar();
            this.footnotePopup = {
                visible: true,
                html: this.hydrateReaderImages(popupHtml),
                targetId: target,
            };
            this.scheduleBindReaderImageListeners();
            return;
        }
        this.jumpToReaderAnchor(target, {returnPoint: this.captureReaderNoteReturnPoint()});
    }

    closeFootnotePopup() {
        if (!this.footnotePopup.visible)
            return;
        this.footnotePopup = {visible: false, html: '', targetId: ''};
        this.scheduleBindReaderImageListeners();
    }

    jumpFromFootnotePopup(targetId = '') {
        const id = String(targetId || this.footnotePopup.targetId || '').trim();
        this.closeFootnotePopup();
        if (id)
            this.jumpToReaderAnchor(id, {returnPoint: this.captureReaderNoteReturnPoint()});
    }

    getReaderInternalLink(target = null) {
        if (!target || !target.closest)
            return null;

        const link = target.closest('a[href], .reader-note-link');
        if (!link || !this.$refs || !this.$refs.page || !this.$refs.page.contains(link))
            return null;

        return this.getReaderLinkTarget(link) ? link : null;
    }

    jumpToReaderAnchor(id = '', options = {}) {
        const safeId = String(id || '').trim();
        if (!safeId)
            return;

        if (this.shouldDeferPagedAnchorJump()) {
            this.pendingReaderAnchorJump = {
                id: safeId,
                returnPoint: options.returnPoint || this.captureReaderNoteReturnPoint(),
            };
            return;
        }

        this.closeContentsDialog();
        this.chromeHidden = false;
        this.readerNoteReturnPoint = options.returnPoint || this.captureReaderNoteReturnPoint();

        this.$nextTick(() => {
            if (this.isPagedMode) {
                const pageIndex = this.findPagedPageIndexByAnchor(safeId);
                if (pageIndex >= 0) {
                    this.setCurrentPagedPage(pageIndex, false);
                    this.bindReaderImageListeners();
                }

                return;
            }

            if (!this.$refs.scroller)
                return;

            const scroller = this.$refs.scroller;
            const target = scroller.querySelector(`#${this.escapeCssId(safeId)}`);
            if (!target)
                return;

            const top = Math.max(0, target.offsetTop - 18);
            scroller.scrollTo({top, behavior: 'smooth'});
        });
    }

    shouldDeferPagedAnchorJump() {
        return !!(
            this.isPagedMode
            && (
                this.bookPreparing
                || this.pagedBuildInProgress
                || this.pagedBuildNeedsRefresh
                || this.pagedViewportFrame
                || this.viewportRefreshFrame
            )
        );
    }

    flushPendingReaderAnchorJump() {
        const pending = this.pendingReaderAnchorJump;
        if (!pending || this.shouldDeferPagedAnchorJump())
            return;

        this.pendingReaderAnchorJump = null;
        this.jumpToReaderAnchor(pending.id, {
            returnPoint: pending.returnPoint || this.captureReaderNoteReturnPoint(),
        });
    }

    returnFromReaderNote() {
        const point = this.readerNoteReturnPoint;
        this.clearPendingReaderNavigationRestore({clearNoteReturn: true});
        if (!point)
            return;

        this.$nextTick(() => {
            if (point.paged || this.isPagedMode) {
                const pageIndex = Number.isFinite(Number(point.spreadPageIndex))
                    ? Number(point.spreadPageIndex)
                    : Number(point.pageIndex || 0);
                this.setCurrentPagedPage(pageIndex, false);
                if (point.sectionId)
                    this.currentSectionId = point.sectionId;
                return;
            }

            const scroller = (this.$refs ? this.$refs.scroller : null);
            if (!scroller)
                return;

            scroller.scrollTo({
                top: Math.max(0, Number(point.scrollTop || 0) || 0),
                behavior: 'smooth',
            });
            if (point.sectionId)
                this.currentSectionId = point.sectionId;
        });
    }

    findPagedPageIndexByAnchor(id = '') {
        const safeId = String(id || '').trim();
        if (!safeId || !this.pagedPages.length)
            return -1;

        if (this.readerPageFootnotes.has(safeId)) {
            // Mobile compaction can move a note's opening onto the previous page.
            const marker = `data-reader-note-anchor="${encodeURIComponent(safeId)}"`;
            const noteIndex = this.pagedPages.findIndex(page => page.html?.includes(marker));
            if (noteIndex >= 0)
                return noteIndex;
        }

        const directIndex = this.pagedPages.findIndex((page) => String((page && page.sectionId) || '').trim() === safeId);
        if (directIndex >= 0)
            return directIndex;

        const anchorIndex = this.pagedPages.findIndex((page) => (
            Array.isArray(page && page.anchorIds)
            && page.anchorIds.some((anchorId) => String(anchorId || '').trim() === safeId)
        ));
        if (anchorIndex >= 0)
            return anchorIndex;

        const htmlId = this.escapeHtml(safeId);
        const needles = [
            `id="${htmlId}"`,
            `id='${htmlId}'`,
            `name="${htmlId}"`,
        ];

        const htmlIndex = this.pagedPages.findIndex((page) => {
            const html = String((page && page.html) || '');
            return needles.some((needle) => html.includes(needle));
        });
        if (htmlIndex >= 0)
            return htmlIndex;

        return this.findPagedPageIndexByAnchorText(safeId);
    }

    findPagedPageIndexByTextSnippet(textSnippet = '', preferredIndex = -1) {
        const safeSnippet = this.normalizeReaderSearchText(textSnippet).toLowerCase();
        if (!safeSnippet || !this.pagedPages.length)
            return -1;

        const needles = [
            safeSnippet.slice(0, 180),
            safeSnippet.slice(0, 120),
            safeSnippet.slice(0, 80),
            safeSnippet.slice(0, 48),
            safeSnippet.slice(0, 24),
        ].filter((value) => value.length >= 12);
        if (!needles.length)
            return -1;

        const preferred = this.pagedPages[preferredIndex];
        if (preferred && this.getHtmlReaderSearchText(preferred.html).includes(needles[0]))
            return preferredIndex;

        let bestIndex = -1;
        let bestMatchLength = 0;
        let bestDistance = Infinity;
        for (let index = 0; index < this.pagedPages.length; index += 1) {
            const page = this.pagedPages[index] || {};
            const pageText = this.getHtmlReaderSearchText(page.html || '');
            if (!pageText)
                continue;
            const matchLength = needles.find(needle => pageText.includes(needle))?.length || 0;
            if (!matchLength)
                continue;

            const distance = (preferredIndex >= 0 ? Math.abs(index - preferredIndex) : 0);
            // Page numbers can shift after resizing. A nearer page with only
            // a short prefix must not win over a more specific match.
            if (matchLength > bestMatchLength || (matchLength === bestMatchLength && distance < bestDistance)) {
                bestIndex = index;
                bestMatchLength = matchLength;
                bestDistance = distance;
                if (!distance && matchLength === needles[0].length)
                    break;
            }
        }

        return bestIndex;
    }

    findPagedPageIndexByReaderTextAnchor(textSnippet = '', textOffset = -1, preferredIndex = -1) {
        let pageIndex = -1;
        if (String(textSnippet || '').startsWith('image:'))
            pageIndex = this.findPagedPageIndexByAnchor(textSnippet);
        if (pageIndex < 0 && textSnippet)
            pageIndex = this.findPagedPageIndexByTextSnippet(textSnippet, preferredIndex);
        if (pageIndex < 0 && Number(textOffset) >= 0)
            pageIndex = this.findPagedPageIndexByTextOffset(textOffset);
        if (pageIndex < 0 && Number(textOffset) >= 0)
            pageIndex = this.findPagedPageIndexByPageStartOffset(textOffset);
        return pageIndex;
    }

    getPagedPageSearchText(index = 0) {
        const page = this.pagedPages[Math.max(0, Math.min(this.pagedPages.length - 1, Number(index || 0) || 0))] || {};
        return this.getHtmlReaderSearchText(page.html || '');
    }

    getHtmlReaderSearchText(html = '') {
        if (!this.htmlSearchTextCache)
            this.htmlSearchTextCache = new Map();
        return readerTextUtils.getHtmlReaderSearchText(html, this.htmlSearchTextCache);
    }

    getReaderRootSearchText(root = null) {
        return readerTextUtils.getReaderRootSearchText(root);
    }

    getPagedSpreadSearchText(index = 0) {
        const safeIndex = Math.max(0, Math.min(this.pagedPages.length - 1, Math.round(Number(index || 0) || 0)));
        const indexes = [safeIndex];
        if (this.isDualPagedSpread && safeIndex + 1 < this.pagedPages.length)
            indexes.push(safeIndex + 1);

        return this.normalizeReaderSearchText(indexes.map(pageIndex => this.getPagedPageSearchText(pageIndex)).filter(Boolean).join(' '));
    }

    getPagedTextOffsetForSnippet(textSnippet = '', pageIndex = 0) {
        return readerSearchUtils.getPagedTextOffsetForSnippet({
            textSnippet,
            pageIndex,
            pagedPages: this.pagedPages,
            getDocumentSearchText: () => this.getReaderDocumentSearchText(),
            getPageSearchText: (idx) => this.getPagedPageSearchText(idx),
        });
    }

    findPagedPageIndexByTextOffset(textOffset = -1) {
        return readerSearchUtils.findPagedPageIndexByTextOffset({
            textOffset,
            pagedPages: this.pagedPages,
            getDocumentSearchText: () => this.getReaderDocumentSearchText(),
            getPageSearchText: (idx) => this.getPagedPageSearchText(idx),
            findByTextSnippet: (snippet) => this.findPagedPageIndexByTextSnippet(snippet),
        });
    }

    findPagedPageIndexByPageStartOffset(textOffset = -1) {
        return readerSearchUtils.findPagedPageIndexByPageStartOffset({
            textOffset,
            pagedPages: this.pagedPages,
            getDocumentSearchText: () => this.getReaderDocumentSearchText(),
            getPageSearchText: (idx) => this.getPagedPageSearchText(idx),
        });
    }

    getPagedPageDocumentStartOffsets() {
        return readerSearchUtils.getPagedPageDocumentStartOffsets({
            pagedPages: this.pagedPages,
            getDocumentSearchText: () => this.getReaderDocumentSearchText(),
            getPageSearchText: (idx) => this.getPagedPageSearchText(idx),
        });
    }

    findReaderNodeByTextSnippet(root = null, textSnippet = '') {
        return readerTextUtils.findReaderNodeByTextSnippet(root, textSnippet);
    }

    isReaderHighlightContainerNode(node = null) {
        return readerTextUtils.isReaderHighlightContainerNode(node);
    }

    normalizeReaderSearchText(text = '') {
        return readerTextUtils.normalizeReaderSearchText(text);
    }

    findPagedPageIndexByAnchorText(id = '') {
        return readerSearchUtils.findPagedPageIndexByAnchorText({
            id,
            readerHtml: this.readerHtml,
            pagedPages: this.pagedPages,
            escapeCssId: (value) => this.escapeCssId(value),
        });
    }

    jumpToAdjacentSection(delta = 0) {
        const index = this.currentSectionIndex;
        if (index < 0)
            return;

        const next = this.contents[index + delta];
        if (next)
            this.jumpToContent(next.id);
    }

    goToRelativePage(delta = 0) {
        if (!this.$refs.scroller)
            return;

        const scroller = this.$refs.scroller;
        if (this.isPagedMode) {
            const nextIndex = this.currentPagedPageIndex + (delta * this.pagedStep);
            if (this.pagesStreaming && this.pagedBuildInProgress && delta > 0 && nextIndex + this.pagedStep > this.pagedPages.length) {
                this.pendingStreamPage = nextIndex;
                return;
            }
            this.setCurrentPagedPage(nextIndex, true);
            return;
        }

        const line = readerTextUtils.scrollLineHeight(this.$refs.readerHtml || scroller);
        const pageHeight = Math.max(1, scroller.clientHeight / 2, scroller.clientHeight - 2 * line);
        const nextTop = Math.max(0, Math.min(
            scroller.scrollHeight - scroller.clientHeight,
            scroller.scrollTop + delta * pageHeight,
        ));
        scroller.scrollTo({top: nextTop, behavior: 'smooth'});
    }

    snapToNearestPage() {
        if (!this.isPagedMode)
            return;
        this.setCurrentPagedPage(this.currentPagedPageIndex, false);
    }

    highlightSwatch(color = '') {
        const meta = highlightColorMeta(color);
        return meta ? meta.swatch : '';
    }

    formatSignedEm(value = 0) {
        const num = Number(value || 0) || 0;
        if (Math.abs(num) < 0.0005)
            return '0em';
        return `${num > 0 ? '+' : ''}${num.toFixed(2)}em`;
    }

    dismissSelectionToolbar() {
        if (this.selectionToolbarTimer) {
            clearTimeout(this.selectionToolbarTimer);
            this.selectionToolbarTimer = null;
        }
        if (this.selectionToolbar.visible) {
            this.selectionToolbar = {
                visible: false,
                x: 0,
                y: 0,
                text: '',
                sectionId: '',
                percent: 0,
                textOffset: -1,
                length: 0,
            };
        }
    }

    scheduleReaderSelectionToolbarUpdate() {
        if (this.selectionToolbarTimer)
            clearTimeout(this.selectionToolbarTimer);
        this.selectionToolbarTimer = setTimeout(() => {
            this.selectionToolbarTimer = null;
            this.updateReaderSelectionToolbar();
        }, 120);
    }

    resolveSelectionAnchor(readerHtmlEl = null, range = null, fallbackLength = 0) {
        const fallbackPercent = Number(this.progress.percent || 0) || 0;
        if (!readerHtmlEl || !range) {
            return {
                sectionId: this.currentSectionId || '',
                textOffset: -1,
                length: fallbackLength,
                percent: fallbackPercent,
            };
        }

        const startContainer = range.startContainer;
        const startElement = startContainer && startContainer.nodeType === Node.ELEMENT_NODE
            ? startContainer
            : startContainer?.parentElement;
        const sectionEl = startElement && startElement.closest
            ? startElement.closest('section.reader-section-block[id], [data-section-id]')
            : null;

        let pageIndex = this.currentPageIndex;
        let pageSectionId = '';
        if (this.isPagedMode) {
            const pageHolder = readerHtmlEl.closest ? readerHtmlEl.closest('[data-page-index]') : null;
            if (pageHolder) {
                const parsed = Number(pageHolder.getAttribute('data-page-index'));
                if (Number.isFinite(parsed) && parsed >= 0)
                    pageIndex = parsed;
                pageSectionId = String(pageHolder.getAttribute('data-section-id') || '').trim();
            }
            const page = this.pagedPages[pageIndex] || null;
            if (!pageSectionId && page?.sectionId)
                pageSectionId = String(page.sectionId || '').trim();
        }

        const sectionId = String(
            sectionEl?.getAttribute?.('id')
            || sectionEl?.getAttribute?.('data-section-id')
            || pageSectionId
            || this.currentSectionId
            || ''
        ).trim();

        const measured = measureSelectionInRoot(readerHtmlEl, range);
        let textOffset = -1;
        let length = fallbackLength;
        if (measured && measured.textOffset >= 0) {
            const baseOffset = this.isPagedMode ? this.getPagedHighlightBaseOffset(pageIndex) : 0;
            textOffset = baseOffset + measured.textOffset;
            length = measured.length || fallbackLength;
        }

        let percent = fallbackPercent;
        if (this.isPagedMode && this.totalPagedLogicalPages > 1) {
            percent = Math.max(0, Math.min(1, pageIndex / (this.totalPagedLogicalPages - 1)));
        }

        return {sectionId, textOffset, length, percent};
    }

    updateReaderSelectionToolbar() {
        if (!this.readerActive || !this.bookUid || this.bookmarkComposerOpen || this.controlsOpen) {
            this.dismissSelectionToolbar();
            return;
        }
        const selection = (typeof window !== 'undefined' && window.getSelection) ? window.getSelection() : null;
        if (!selection || selection.isCollapsed || selection.rangeCount === 0) {
            this.dismissSelectionToolbar();
            return;
        }
        const text = String(selection.toString() || '').replace(/\s+/g, ' ').trim();
        if (text.length < 2) {
            this.dismissSelectionToolbar();
            return;
        }
        const range = selection.getRangeAt(0);
        const common = range.commonAncestorContainer;
        const hostElement = common && common.nodeType === Node.ELEMENT_NODE ? common : common?.parentElement;
        const readerHtmlEl = hostElement && hostElement.closest ? hostElement.closest('.reader-html') : null;
        if (!readerHtmlEl || !this.$refs.page || !this.$refs.page.contains(readerHtmlEl)) {
            this.dismissSelectionToolbar();
            return;
        }
        const rect = range.getBoundingClientRect();
        if (!rect || (!rect.width && !rect.height)) {
            this.dismissSelectionToolbar();
            return;
        }
        const toolbarHeight = 44;
        const y = rect.top >= toolbarHeight + 16 ? (rect.top - toolbarHeight - 10) : (rect.bottom + 10);
        const x = rect.left + rect.width / 2;
        const clipped = text.slice(0, 600);
        const anchor = this.resolveSelectionAnchor(readerHtmlEl, range, clipped.length);
        this.selectionToolbar = {
            visible: true,
            x,
            y,
            text: clipped,
            sectionId: anchor.sectionId,
            percent: anchor.percent,
            textOffset: anchor.textOffset,
            length: anchor.length,
        };
    }

    openSelectionLookup(mode) {
        const {text, textOffset} = this.selectionToolbar;
        this.clearBrowserSelection();
        if (!text) return;
        const lookup = {mode, text, items:[], bookUid:this.bookUid};
        if (mode === 'mentions') {
            try {
                const content = this.isPagedMode ? this.getPagedHighlightState().docText
                    : collectHighlightTextMap(this.$refs.readerHtml).text;
                lookup.items = earlierMentions(content, text, textOffset);
            } catch (e) { lookup.error = e.message; }
        }
        this.selectionLookup = lookup;
    }

    jumpToMention(textOffset) {
        const current = this.selectionLookup;
        this.selectionLookup = null;
        if (current?.bookUid !== this.bookUid) return;
        const point = this.captureReaderNoteReturnPoint();
        if (this.isPagedMode) {
            this.jumpToBookmark({textOffset});
        } else {
            const target = collectHighlightTextMap(this.$refs.readerHtml).charMap[textOffset];
            if (!target) return;
            const range = document.createRange();
            range.setStart(target.node, target.rawIndex);
            range.setEnd(target.node, target.rawIndex + 1);
            const scroller = this.$refs.scroller;
            scroller.scrollTop += range.getBoundingClientRect().top - scroller.getBoundingClientRect().top - scroller.clientHeight / 3;
        }
        this.readerNoteReturnPoint = point;
    }

    clearBrowserSelection() {
        try {
            const selection = window.getSelection ? window.getSelection() : null;
            if (selection && selection.removeAllRanges)
                selection.removeAllRanges();
        } catch (e) {
            // ignore
        }
        this.dismissSelectionToolbar();
    }

    async highlightCurrentSelection(color = 'yellow') {
        const snap = {...this.selectionToolbar};
        this.clearBrowserSelection();
        if (!snap.text)
            return;
        if (!await this.ensureReaderProfileReady())
            return;
        await this.saveBookmark({
            title: this.currentSectionTitle || this.title || this.uiText.bookmarkTitle,
            excerpt: snap.text,
            note: '',
            color: normalizeHighlightColor(color) || 'yellow',
            percent: snap.percent,
            sectionId: snap.sectionId,
            textOffset: snap.textOffset,
            length: snap.length,
        }, 'Цитата выделена');
    }

    async openNoteForSelection() {
        const snap = {...this.selectionToolbar};
        this.clearBrowserSelection();
        if (!snap.text)
            return;
        if (!await this.ensureReaderProfileReady())
            return;
        this.bookmarkDraft = {
            id: '',
            title: this.currentSectionTitle || this.title || this.uiText.bookmarkTitle,
            excerpt: snap.text,
            note: '',
            color: 'yellow',
            percent: snap.percent,
            sectionId: snap.sectionId,
            textOffset: snap.textOffset,
            length: snap.length,
        };
        this.bookmarkComposerOpen = true;
    }

    async copyCurrentSelection() {
        const text = String(this.selectionToolbar.text || '').trim();
        this.clearBrowserSelection();
        if (!text)
            return;
        try {
            if (navigator.clipboard && navigator.clipboard.writeText) {
                await navigator.clipboard.writeText(text);
            } else {
                const area = document.createElement('textarea');
                area.value = text;
                area.setAttribute('readonly', 'readonly');
                area.style.position = 'fixed';
                area.style.opacity = '0';
                document.body.appendChild(area);
                area.select();
                document.execCommand('copy');
                document.body.removeChild(area);
            }
            this.$root.notify.success('Цитата скопирована', '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.notify.error('Не удалось скопировать текст', '', this.readerNotifyOptions);
        }
    }

    async bookmarkCurrentSelection() {
        const snap = {...this.selectionToolbar};
        this.clearBrowserSelection();
        if (!snap.text)
            return;
        if (!await this.ensureReaderProfileReady())
            return;
        await this.saveBookmark({
            title: this.currentSectionTitle || this.title || this.uiText.bookmarkTitle,
            excerpt: snap.text,
            note: '',
            color: '',
            percent: snap.percent,
            sectionId: snap.sectionId,
            textOffset: snap.textOffset,
            length: snap.length,
        }, this.uiText.bookmarkAdded);
    }

    editBookmark(item = null) {
        if (!item || !item.id)
            return;
        this.dismissSelectionToolbar();
        this.bookmarkDraft = {
            id: String(item.id),
            title: String(item.title || this.title || this.uiText.bookmarkTitle),
            excerpt: String(item.excerpt || ''),
            note: String(item.note || ''),
            color: normalizeHighlightColor(item.color),
            percent: Number(item.percent || 0) || 0,
            sectionId: String(item.sectionId || ''),
            textOffset: Number.isFinite(Number(item.textOffset)) ? Number(item.textOffset) : -1,
            length: Number(item.length || 0) || 0,
        };
        this.bookmarkComposerOpen = true;
    }

    async saveEditedBookmark() {
        const api = this.$root.api;
        const bookmarkId = String(this.bookmarkDraft.id || '').trim();
        if (!api || !this.bookUid || !bookmarkId)
            return;
        try {
            const response = await api.updateReaderBookmark(this.bookUid, bookmarkId, {
                title: this.bookmarkDraft.title || this.title || this.uiText.bookmarkTitle,
                note: String(this.bookmarkDraft.note || '').trim(),
                color: normalizeHighlightColor(this.bookmarkDraft.color),
            });
            this.bookmarks = Array.isArray(response.bookmarks) ? response.bookmarks : this.bookmarks;
            this.bookmarkComposerOpen = false;
            this.$root.notify.success('Изменения сохранены', '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.error);
        }
    }

    async removeEditingBookmark() {
        const bookmarkId = String(this.bookmarkDraft.id || '').trim();
        this.bookmarkComposerOpen = false;
        if (bookmarkId)
            await this.removeBookmark(bookmarkId);
    }

    get bookmarkBook() {
        return {title: this.title, author: this.authorLine, series: this.seriesLine};
    }

    exportBookmarksToMarkdown() {
        if (!this.bookmarks.length)
            return;
        const ok = downloadBookmarksMarkdown({
            ...this.bookmarkBook,
            bookmarks: this.bookmarks,
            contents: this.contents,
        });
        if (ok)
            this.$root.notify.success('Заметки экспортированы в Markdown', '', this.readerNotifyOptions);
    }

    async copyBookmarksToMarkdown() {
        if (!this.bookmarks.length)
            return;
        try {
            await copyBookmarksMarkdown({
                ...this.bookmarkBook,
                bookmarks: this.bookmarks,
                contents: this.contents,
            });
            this.$root.notify.success('Markdown скопирован в буфер обмена', '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.notify.error('Не удалось скопировать Markdown', '', this.readerNotifyOptions);
        }
    }

    async addCurrentBookmark() {
        if (!await this.ensureReaderProfileReady())
            return;

        const browserSelection = (window.getSelection ? window.getSelection() : null);
        const selection = (browserSelection ? String(browserSelection.toString() || '').replace(/\s+/g, ' ').trim() : '');
        if (selection) {
            let anchor = {
                sectionId: this.currentSectionId || '',
                textOffset: -1,
                length: Math.min(600, selection.length),
                percent: Number(this.progress.percent || 0) || 0,
            };
            if (browserSelection && browserSelection.rangeCount > 0) {
                const range = browserSelection.getRangeAt(0);
                const common = range.commonAncestorContainer;
                const hostElement = common && common.nodeType === Node.ELEMENT_NODE ? common : common?.parentElement;
                const readerHtmlEl = hostElement && hostElement.closest ? hostElement.closest('.reader-html') : null;
                if (readerHtmlEl && this.$refs.page && this.$refs.page.contains(readerHtmlEl))
                    anchor = this.resolveSelectionAnchor(readerHtmlEl, range, Math.min(600, selection.length));
            }
            this.dismissSelectionToolbar();
            this.bookmarkDraft = {
                id: '',
                title: this.currentSectionTitle || this.title || this.uiText.bookmarkTitle,
                excerpt: selection.slice(0, 600),
                note: '',
                color: '',
                percent: anchor.percent,
                sectionId: anchor.sectionId,
                textOffset: anchor.textOffset,
                length: anchor.length,
            };
            this.bookmarkComposerOpen = true;
            return;
        }

        await this.saveBookmark({
            title: this.currentSectionTitle || this.title || this.uiText.bookmarkTitle,
            excerpt: '',
            note: '',
            color: '',
            percent: Number(this.progress.percent || 0) || 0,
            sectionId: this.currentSectionId || '',
        });
    }

    async saveBookmark(bookmark = {}, successText = this.uiText.bookmarkAdded) {
        const api = this.$root.api;
        if (!api || !this.bookUid)
            return;

        try {
            const response = await api.addReaderBookmark(this.bookUid, bookmark);
            this.bookmarks = Array.isArray(response.bookmarks) ? response.bookmarks : this.bookmarks;
            this.currentPlacesTab = (String(bookmark.note || '').trim() ? 'notes' : 'bookmarks');
            this.$root.notify.success(successText, '', this.readerNotifyOptions);
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.error);
        }
    }

    async saveBookmarkDraft(mode = 'bookmark') {
        const note = (mode === 'note' ? String(this.bookmarkDraft.note || '').trim() : '');
        await this.saveBookmark({
            title: this.bookmarkDraft.title || this.currentSectionTitle || this.title || this.uiText.bookmarkTitle,
            excerpt: this.bookmarkDraft.excerpt || '',
            note,
            color: normalizeHighlightColor(this.bookmarkDraft.color),
            percent: Number(this.bookmarkDraft.percent || 0) || 0,
            sectionId: this.bookmarkDraft.sectionId || '',
            textOffset: this.bookmarkDraft.textOffset,
            length: this.bookmarkDraft.length,
        }, mode === 'note' ? this.uiText.noteSaved : this.uiText.bookmarkAdded);
        this.bookmarkComposerOpen = false;
        this.bookmarkDraft = {
            id: '',
            title: '',
            excerpt: '',
            note: '',
            color: '',
            percent: 0,
            sectionId: '',
            textOffset: -1,
            length: 0,
        };
        this.openPlacesDialog(mode === 'note' ? 'notes' : 'bookmarks');
    }

    async removeBookmark(bookmarkId = '') {
        const api = this.$root.api;
        if (!api || !this.bookUid || !bookmarkId)
            return;

        try {
            const response = await api.deleteReaderBookmark(this.bookUid, bookmarkId);
            this.bookmarks = Array.isArray(response.bookmarks) ? response.bookmarks : [];
        } catch (e) {
            this.$root.stdDialog.alert(e.message, 'Ошибка');
        }
    }

    jumpToBookmark(bookmark = {}) {
        if(bookmark.note && this.bookUid && this.config.profileAuthorized && this.config.clientApi?.features?.includes('readingGoals'))
            this.$root.api.request({action:'reading-goals',operation:'visit',bookUid:this.bookUid,markId:bookmark.id},15,{suppressProfileLogin:true}).catch(()=>{});
        this.clearPendingReaderNavigationRestore({clearNoteReturn: true});
        this.bookmarksDialogOpen = false;
        this.chromeHidden = false;
        if (!this.$refs.scroller)
            return;

        this.$nextTick(() => {
            const scroller = this.$refs.scroller;
            const percent = Math.max(0, Math.min(1, Number(bookmark.percent || 0) || 0));
            const excerpt = String(bookmark.excerpt || '').trim();
            const bookmarkId = String(bookmark.id || '').trim();

            if (!this.isPagedMode && bookmarkId && this.$refs.readerHtml) {
                const escapedId = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(bookmarkId) : bookmarkId.replace(/"/g, '\\"');
                const mark = this.$refs.readerHtml.querySelector(`mark[data-bookmark-id="${escapedId}"]`);
                if (mark && mark.scrollIntoView) {
                    mark.scrollIntoView({behavior: this.effectiveReaderTheme === 'eink' ? 'auto' : 'smooth', block: 'center'});
                    return;
                }
            }

            if (this.isPagedMode && Number(bookmark.textOffset) >= 0 && this.pagedPages.length) {
                const targetOffset = Number(bookmark.textOffset);
                const offsets = this.getPagedHighlightBaseOffsets();
                let matchedByOffset = -1;
                for (let index = 0; index < offsets.length; index += 1) {
                    const start = offsets[index];
                    const nextStart = index + 1 < offsets.length ? offsets[index + 1] : Infinity;
                    if (targetOffset >= start && targetOffset < nextStart) {
                        matchedByOffset = index;
                        break;
                    }
                }
                if (matchedByOffset >= 0) {
                    this.setCurrentPagedPage(matchedByOffset, true);
                    return;
                }
            }

            if (this.isPagedMode && excerpt && typeof this.findPagedPageIndexByReaderTextAnchor === 'function') {
                const approxPage = percent > 0 ? Math.round((this.totalPagedLogicalPages - 1) * percent) : 0;
                const matchedPage = this.findPagedPageIndexByReaderTextAnchor(excerpt.slice(0, 140), {
                    preferredPageIndex: approxPage,
                    sectionId: String(bookmark.sectionId || '').trim(),
                });
                if (matchedPage >= 0) {
                    this.setCurrentPagedPage(matchedPage, true);
                    return;
                }
            }

            if (percent > 0) {
                if (this.isPagedMode) {
                    this.setCurrentPagedPage(Math.round((this.totalPagedLogicalPages - 1) * percent), true);
                    return;
                }

                const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
                const top = maxScroll * percent;
                scroller.scrollTo({top, behavior: 'smooth'});
                return;
            }

            const sectionId = String(bookmark.sectionId || '').trim();
            if (sectionId) {
                this.jumpToContent(sectionId);
                return;
            }

            if (this.isPagedMode) {
                this.setCurrentPagedPage(Math.round((this.totalPagedLogicalPages - 1) * percent), true);
                return;
            }

            const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
            const top = maxScroll * percent;
            scroller.scrollTo({top, behavior: 'smooth'});
        });
    }

    jumpToProgress() {
        this.clearPendingReaderNavigationRestore({clearNoteReturn: true});
        this.bookmarksDialogOpen = false;
        this.restorePending = true;
        this.$nextTick(() => {
            requestAnimationFrame(() => this.restoreProgress());
        });
    }

    formatBookmarkDate(value = '') {
        return readerProgressUtils.formatBookmarkDate(value);
    }

    handleReaderProgressGenerationResponse(rawResponseProgress = {}) {
        if (!rawResponseProgress || typeof rawResponseProgress !== 'object')
            return false;

        const responseGeneration = Number(rawResponseProgress.generation);
        if (Number.isFinite(responseGeneration))
            this.readerProgressGeneration = Math.max(0, Math.round(responseGeneration));

        if (rawResponseProgress.reset !== true && rawResponseProgress.generationMismatch !== true)
            return false;

        this.savedPercent = rawResponseProgress.reset ? 0 : rawResponseProgress.percent;
        if (rawResponseProgress.reset === true) {
            this.progress = this.normalizeReaderProgress({
                generation: this.readerProgressGeneration,
            });
            this.currentSectionId = '';
            this.clearStoredReaderProgress(this.bookUid);
            return true;
        }

        this.progress = this.normalizeReaderProgress(rawResponseProgress);
        this.currentSectionId = String(this.progress.sectionId || '').trim();
        this.writeStoredReaderProgress(this.progress);
        return true;
    }

    async persistProgress() {
        if (this.scanDocument || !this.bookUid)
            return;
        if (
            this.isPagedMode
            && (this.restorePending || this.pagedBuildInProgress || !this.pagedPages.length)
        ) {
            if (this.pagedBuildInProgress && this.pagedPages.length)
                this.progressPersistPendingAfterPagedBuild = true;
            return;
        }

        const requestProgress = this.normalizeReaderProgress(Object.assign({}, this.progress, {
            sectionId: this.currentSectionId || this.progress.sectionId || '',
        }));
        this.writeStoredReaderProgress(requestProgress);

        if (this.readerProfileWarningVisible && !this.hasReaderProfileAccessToken)
            return;

        const api = this.$root.api;
        if (!api)
            return;

        const progressPatch = {
            percent: requestProgress.percent,
            sectionId: requestProgress.sectionId,
            pageIndex: requestProgress.pageIndex,
            textOffset: requestProgress.textOffset,
            textSnippet: requestProgress.textSnippet,
            updatedAt: requestProgress.updatedAt,
            generation: this.readerProgressGeneration,
        };
        progressPatch.baseRevision = this.readerProgressRevision;
        const uid = this.bookUid, scope = this.currentUserId, source = this.readerSourceKey;
        let response = await api.updateReaderProgress(uid, progressPatch, {userId:scope, suppressProfileLogin: true});
        if (source !== this.readerSourceKey) return;
        let rawResponseProgress = (response && response.progress ? response.progress : {});
        this.readerProgressRevision = Number(rawResponseProgress.revision) || 0;
        if (rawResponseProgress.conflict) {
            this.savedPercent = rawResponseProgress.percent;
            this.progress = this.normalizeReaderProgress(rawResponseProgress);
            this.currentSectionId = this.progress.sectionId || '';
            this.writeStoredReaderProgress();
            this.jumpToProgress();
            this.$root.notify.warning('На другом устройстве сохранена новая позиция. Восстанавливаем её.');
            return;
        }
        const responseGeneration = Number(rawResponseProgress && rawResponseProgress.generation);
        if (Number.isFinite(responseGeneration)) {
            this.readerProgressGeneration = Math.max(0, Math.round(responseGeneration));
            progressPatch.generation = this.readerProgressGeneration;
        }
        if (this.handleReaderProgressGenerationResponse(rawResponseProgress))
            return;

        const currentProgress = this.normalizeReaderProgress(this.progress);
        const requestTime = Date.parse(requestProgress.updatedAt || '');
        const currentTime = Date.parse(currentProgress.updatedAt || '');
        if (
            Number.isFinite(requestTime)
            && Number.isFinite(currentTime)
            && currentTime > requestTime
        ) {
            currentProgress.revision = this.readerProgressRevision;
            this.progress.revision = this.readerProgressRevision;
            this.writeStoredReaderProgress(currentProgress);
            return;
        }

        const responseProgress = this.normalizeReaderProgress(rawResponseProgress);
        const responseDiffers = (
            responseProgress.pageIndex !== requestProgress.pageIndex
            || responseProgress.textOffset !== requestProgress.textOffset
            || String(responseProgress.textSnippet || '') !== String(requestProgress.textSnippet || '')
            || Math.abs((responseProgress.percent || 0) - (requestProgress.percent || 0)) > 0.0001
            || String(responseProgress.sectionId || '') !== String(requestProgress.sectionId || '')
        );
        if (responseDiffers && rawResponseProgress.revision === undefined) {
            response = await api.updateReaderProgress(uid, Object.assign({}, progressPatch, {force: true}), {userId:scope, suppressProfileLogin: true});
            if (source !== this.readerSourceKey) return;
            rawResponseProgress = (response && response.progress ? response.progress : {});
            const forcedGeneration = Number(rawResponseProgress && rawResponseProgress.generation);
            if (Number.isFinite(forcedGeneration))
                this.readerProgressGeneration = Math.max(0, Math.round(forcedGeneration));
            if (this.handleReaderProgressGenerationResponse(rawResponseProgress))
                return;
        }

        const savedProgress = rawResponseProgress.revision === undefined
            ? this.mergeReaderProgress(this.progress, rawResponseProgress)
            : this.normalizeReaderProgress(rawResponseProgress);
        this.progress = Object.assign({}, this.progress, savedProgress);
        this.currentSectionId = String(this.progress.sectionId || this.currentSectionId || '').trim();
        this.writeStoredReaderProgress();
        await this.continueFinishedSeries(rawResponseProgress);
    }

    async continueFinishedSeries(saved) {
        const finished = finishedInReader(this.savedPercent, saved);
        this.savedPercent = saved.percent;
        if (!finished || !this.seriesBook) return;
        const source = this.readerSourceKey;
        const current = () => source === this.readerSourceKey && this.isBookMarkedRead;
        try {
            await queueNextVolume(this.$root.api, {
                book:this.seriesBook, uid:this.bookUid, userId:this.currentUserId,
                generation:this.readerProgressGeneration, config:this.config,
            }, current);
        } catch {
            if (current()) this.$root.notify.warning('Не удалось проверить следующий том серии.');
        }
    }

    queuePersistProgress() {
        const source = this.readerSourceKey;
        const previous = this.progressSavePromise || Promise.resolve();
        const request = previous.catch(() => {}).then(() => {
            if (source === this.readerSourceKey) return this.persistProgress();
        })
            .catch(() => {})
            .finally(() => {
                if (this.progressSavePromise === request)
                    this.progressSavePromise = null;
            });
        this.progressSavePromise = request;
        return request;
    }

    toggleCurrentBookRead() {
        if (!this.markingReadPromise)
            this.markingReadPromise = this.changeReadStatus().finally(() => { this.markingReadPromise = null; });
        return this.markingReadPromise;
    }

    async changeReadStatus() {
        if (!this.bookUid)
            return;

        if (!await this.ensureReaderProfileReady())
            return;

        const api = this.$root.api;
        if (!api)
            return;

        const read = !this.isBookMarkedRead;
        const source = this.readerSourceKey;
        try {
            const result = await api.markReaderBooksRead([this.bookUid], read);
            if (source !== this.readerSourceKey) return;
            this.progress = Object.assign({}, this.progress, {
                percent: (read ? 1 : 0),
                sectionId: '',
                pageIndex: 0,
                textOffset: -1,
                textSnippet: '',
                updatedAt: new Date().toISOString(),
            });
            this.currentSectionId = '';
            this.$root.notify.success(read ? this.uiText.readMarked : this.uiText.readUnmarked, '', this.readerNotifyOptions);
            if (result?.changedBooks) await this.continueFinishedSeries(this.progress);
            else this.savedPercent = this.progress.percent;
        } catch (e) {
            this.$root.stdDialog.alert(e.message, this.uiText.error);
        }
    }

    readerPreferenceChanges() {
        // RC14 merges at the top level only. Send the entire changed device
        // or E-Ink profile, but never include unrelated top-level fields.
        const patch = {...this.pendingThemeChoice};
        for (const key of Object.keys(this.defaultReaderPreferences)) {
            if (['theme', 'followAppTheme', 'readerPreferencesVersion'].includes(key)) continue;
            if (!_.isEqual(this.preferenceBaseline[key], this.preferences[key]))
                patch[key] = this.preferences[key];
        }
        return patch;
    }

    async persistPreferences() {
        const userId = this.currentUserId;
        const api = this.$root.api;
        const sync = api?.readerThemeSync;
        const submitted = _.cloneDeep(this.readerPreferenceChanges());
        const previous = this.preferenceBaseline;
        this.preferenceBaseline = this.preferences;
        this.pendingThemeChoice = null;
        const local = this.writeStoredReaderPreferences();
        if (!api || !this.currentProfileReaderPreferences || userId !== this.currentUserId || !Object.keys(submitted).length)
            return local;

        try {
            const [result] = await Promise.all([
                api.updateReaderPreferences(submitted, {suppressProfileLogin: true, userId}), local,
            ]);
            if (sync !== api.readerThemeSync || userId !== this.currentUserId || !result?.preferences) return;
            const canonical = result.preferences;
            if ('backgroundImage' in submitted && this.preferences.backgroundImage === submitted.backgroundImage) {
                if (String(submitted.backgroundImage || '').startsWith('data:image/') && canonical.backgroundImage) {
                    this.localReaderBackground = {source: canonical.backgroundImage, data: submitted.backgroundImage};
                }
                // A font/spacing edit made while saving must not be overwritten.
                this.preferences = {...this.preferences, backgroundImage: canonical.backgroundImage || ''};
                this.preferenceBaseline = {...this.preferenceBaseline, backgroundImage: this.preferences.backgroundImage};
                await this.writeStoredReaderPreferences();
            }
        } catch (e) {
            if (sync !== api.readerThemeSync || userId !== this.currentUserId) return;
            // Keep unsaved non-theme edits available for the next save. A failed
            // toggle rolls back in the shared session and can be clicked again.
            const baseline = {...this.preferenceBaseline};
            for (const key of Object.keys(submitted)) {
                if (_.isEqual(baseline[key], submitted[key])) baseline[key] = previous[key];
            }
            this.preferenceBaseline = baseline;
            if ((e && e.message) !== 'need_profile_login')
                throw e;
        }
    }

    mergeReaderPreferences(preferences = {}) {
        if (!preferences || typeof preferences !== 'object')
            return this.preferences;

        const normalized = this.normalizeReaderSpacingPreferences(this.migrateReaderPreferences(preferences));
        const nextPreferences = Object.assign({}, this.preferences, normalized, {
            einkProfile: Object.assign(
                {},
                this.preferences.einkProfile || {},
                this.normalizeReaderSpacingPreferences(normalized.einkProfile || {}),
            ),
        });
        this.mergeReaderDeviceProfiles(nextPreferences, this.preferences, normalized);
        if (nextPreferences.einkProfile)
            this.mergeReaderDeviceProfiles(nextPreferences.einkProfile, this.preferences.einkProfile || {}, normalized.einkProfile || {});
        return nextPreferences;
    }

    migrateReaderPreferences(preferences = {}) {
        if (!preferences || typeof preferences !== 'object')
            return {};

        const next = _.cloneDeep(preferences);
        const version = Math.max(0, parseInt(next.readerPreferencesVersion, 10) || 0);
        if (version < 2) {
            next.textShadow = false;
            next.einkProfile = Object.assign({}, next.einkProfile || {}, {textShadow: false});
        }
        if (
            version < 3
            && next.contentWidthMode === 'fixed'
            && (Number(next.contentWidth || 1040) || 1040) === 1040
        ) {
            // The previous desktop default constrained the whole two-page
            // spread to 1040px. Migrate only that untouched default; custom
            // fixed widths remain an explicit reader preference.
            next.contentWidthMode = 'viewport';
        }
        next.readerPreferencesVersion = readerPreferencesVersion;
        return next;
    }

    normalizeReaderSpacingPreferences(preferences = {}) {
        if (!preferences || typeof preferences !== 'object')
            return {};

        const next = Object.assign({}, preferences);
        const hasOwn = key => Object.prototype.hasOwnProperty.call(next, key);
        const numberOrNull = value => {
            const number = Number(value);
            return Number.isFinite(number) ? number : null;
        };

        const vertical = numberOrNull(next.pageVerticalPadding);
        if (vertical != null) {
            if (!hasOwn('pagePaddingTop'))
                next.pagePaddingTop = vertical;
            if (!hasOwn('pagePaddingBottom'))
                next.pagePaddingBottom = Math.max(0, vertical + 4);
        }

        const horizontal = numberOrNull(next.pageHorizontalPadding);
        if (horizontal != null) {
            if (!hasOwn('pagePaddingLeft'))
                next.pagePaddingLeft = horizontal;
            if (!hasOwn('pagePaddingRight'))
                next.pagePaddingRight = horizontal;
        }

        const outer = numberOrNull(next.pageOuterGap);
        if (outer != null) {
            if (!hasOwn('pageOuterGapTop'))
                next.pageOuterGapTop = outer;
            if (!hasOwn('pageOuterGapBottom'))
                next.pageOuterGapBottom = outer;
        }

        for (const key of readerDeviceProfileKeys) {
            if (next[key] && typeof next[key] === 'object')
                next[key] = this.normalizeReaderSpacingPreferences(next[key]);
        }

        return next;
    }

    mergeReaderDeviceProfiles(target = {}, base = {}, incoming = {}) {
        return readerProgressUtils.mergeReaderDeviceProfiles(target, base, incoming, readerDeviceProfileKeys);
    }

    applyReaderPreferences(preferences = {}, options = {}) {
        const draft = this.readerPreferenceChanges();
        const incoming = this.mergeReaderPreferences(preferences);
        this.preferenceBaseline = incoming;
        const nextPreferences = {...incoming, ...draft};
        if (this.profileFollowAppTheme !== null)
            nextPreferences.followAppTheme = this.profileFollowAppTheme;
        if (_.isEqual(nextPreferences, this.preferences)) {
            if (options.persistLocal)
                this.writeStoredReaderPreferences();
            this.cacheReaderBackground();
            return;
        }

        this.preferences = nextPreferences;
        if (options.persistLocal)
            this.writeStoredReaderPreferences();
        this.cacheReaderBackground();
    }

    isReaderBackgroundPath(image) {
        return readerProgressUtils.isReaderBackgroundPath(image);
    }

    async cacheReaderBackground() {
        const image = String(this.preferences.backgroundImage || '');
        if (!this.isReaderBackgroundPath(image) || this.readerBackgroundLoadSource === image
            || this.localReaderBackground?.source === image || typeof fetch !== 'function' || typeof FileReader === 'undefined') return;
        this.readerBackgroundLoadSource = image;
        const userId = this.currentUserId;
        try {
            const token = this.settings.profileAccessToken || this.$root?.api?.profileAccessToken;
            const response = await fetch(image, {
                credentials: 'same-origin', mode: 'same-origin', redirect: 'error', cache: 'no-store',
                headers: token ? {'X-Inpx-Profile-Token': token} : {},
            });
            if (!response.ok) return;
            const blob = await response.blob();
            if (blob.size > this.readerBackgroundMaxBytes || !blob.type.startsWith('image/')) return;
            const data = await new Promise((resolve, reject) => {
                const reader = new FileReader();
                reader.onload = () => resolve(String(reader.result || ''));
                reader.onerror = reject;
                reader.readAsDataURL(blob);
            });
            if (!this.readerActive || userId !== this.currentUserId || image !== this.preferences.backgroundImage) return;
            this.localReaderBackground = {source: image, data};
            await this.writeStoredReaderPreferences();
        } catch { /* The online background still works when offline storage is unavailable. */ }
        finally {if (this.readerBackgroundLoadSource === image) this.readerBackgroundLoadSource = '';}
    }

    async applyStoredReaderPreferences() {
        const userId = this.currentUserId;
        const stored = await readerPreferencesStorage.read(userId);
        if (userId !== this.currentUserId || !this.readerActive || !stored) return;
        if (!this.profileReaderPreferencesApplied) this.applyReaderPreferences(stored.preferences);
        if (stored.background?.source === this.preferences.backgroundImage) this.localReaderBackground = stored.background;
    }

    readStoredReaderPreferences() {
        return readerPreferencesStorage.readSync(this.currentUserId);
    }

    readStoredReaderProgress() {
        if (typeof localStorage === 'undefined' || !this.bookUid)
            return null;

        try {
            const parsed = JSON.parse(localStorage.getItem(readerProgressStorageKey) || '{}');
            const byUser = (parsed && parsed.byUser && typeof parsed.byUser === 'object') ? parsed.byUser : {};
            const userId = String(this.currentUserId || '').trim();
            const bucket = userId
                ? byUser[userId]
                : ((parsed && parsed.progress && typeof parsed.progress === 'object') ? parsed.progress : {});
            const progress = bucket && typeof bucket === 'object' ? bucket[this.bookUid] : null;
            return progress && typeof progress === 'object' ? progress : null;
        } catch (e) {
            return null;
        }
    }

    readerProgressAfterReset(progress = null, resetAt = '', generation = 0) {
        return readerProgressUtils.readerProgressAfterReset(progress, resetAt, generation);
    }

    clearStoredReaderProgress(bookUid = '', options = {}) {
        clearStoredReaderProgress(this.currentUserId, bookUid, options);
    }

    writeStoredReaderPreferences() {
        return readerPreferencesStorage.write(this.currentUserId, this.preferences, this.localReaderBackground);
    }

    writeStoredReaderProgress(progress = null) {
        if (typeof localStorage === 'undefined' || !this.bookUid)
            return;

        try {
            const raw = localStorage.getItem(readerProgressStorageKey);
            const parsed = raw ? JSON.parse(raw) : {};
            const byUser = (parsed && parsed.byUser && typeof parsed.byUser === 'object') ? parsed.byUser : {};
            const userId = String(this.currentUserId || '').trim();
            const nextProgress = this.normalizeReaderProgress(progress || this.progress);
            const globalProgress = (parsed && parsed.progress && typeof parsed.progress === 'object') ? parsed.progress : {};
            const existingBucket = userId ? byUser[userId] : globalProgress;
            const existingProgress = existingBucket && typeof existingBucket === 'object'
                ? this.normalizeReaderProgress(existingBucket[this.bookUid] || {})
                : null;
            const protectForwardProgress = !!(
                this.isPagedMode
                && (this.loading || this.bookPreparing || this.restorePending || this.pagedBuildInProgress || !this.pagedPages.length)
            );
            if (protectForwardProgress && existingProgress) {
                const existingTime = Date.parse(existingProgress.updatedAt || '');
                const nextTime = Date.parse(nextProgress.updatedAt || '');
                if (
                    Number.isFinite(existingTime)
                    && Number.isFinite(nextTime)
                    && nextTime > existingTime
                    && nextTime - existingTime < 120000
                    && (
                        existingProgress.pageIndex > nextProgress.pageIndex
                        || existingProgress.percent > nextProgress.percent + 0.0001
                    )
                )
                    return;
            }

            if (userId) {
                const scoped = (byUser[userId] && typeof byUser[userId] === 'object') ? byUser[userId] : {};
                scoped[this.bookUid] = nextProgress;
                byUser[userId] = scoped;
            }

            if (!userId) globalProgress[this.bookUid] = nextProgress;

            localStorage.setItem(readerProgressStorageKey, JSON.stringify({
                progress: globalProgress,
                byUser,
            }));
        } catch (e) {
            // ignore storage failures
        }
    }

    normalizeReaderProgress(progress = {}) {
        return readerProgressUtils.normalizeReaderProgress(progress, this.readerProgressGeneration);
    }

    mergeReaderProgress(primary = {}, secondary = {}, options = {}) {
        return readerProgressUtils.mergeReaderProgress(primary, secondary, options, this.readerProgressGeneration);
    }

    shouldUploadRestoredReaderProgress(serverProgress = {}, restoredProgress = {}) {
        return readerProgressUtils.shouldUploadRestoredReaderProgress(serverProgress, restoredProgress, this.readerProgressGeneration);
    }

    hasReaderProgressPlace(progress = {}) {
        return readerProgressUtils.hasReaderProgressPlace(progress, this.readerProgressGeneration);
    }

    async promptReaderProfileLogin() {
        const api = this.$root.api;
        const target = this.currentSelectedProfile;
        if (!api)
            return false;

        try {
            if (document.fullscreenElement && this.fullscreenActive) {
                try {
                    await document.exitFullscreen();
                    await new Promise(resolve => setTimeout(resolve, 0));
                } catch (fullscreenError) {
                    // Ignore fullscreen exit failures and still attempt to show the dialog.
                }
            }

            await api.showProfileLoginDialog(
                target && !this.config.profileAuthorized && !target.anonymousProfile ? target.login || '' : '',
                {
                    dialogClass: 'std-dialog-card--reader',
                    dialogStyle: this.readerDialogStyle,
                },
            );
            this.profileWarningNotifiedKey = '';
            if (this.bookUid && !this.isStandaloneMode) {
                window.location.reload();
                return true;
            } else if (!this.bookUid && !this.isStandaloneMode) {
                await this.loadReaderHome();
            }
            return true;
        } catch (e) {
            const message = e.message || String(e);
            if (message !== '\u0412\u0445\u043e\u0434 \u0432 \u043f\u0440\u043e\u0444\u0438\u043b\u044c \u043e\u0442\u043c\u0435\u043d\u0451\u043d')
                this.$root.stdDialog.alert(message, this.uiText.error);
            return false;
        }
    }

    async handleReaderProfileChipClick() {
        if (this.readerProfileCanLogin)
            await this.promptReaderProfileLogin();
    }

    async openReaderAudio() {
        if (this.$root.globalAudio?.resumePanel(this)) return;
        if (this.browserSpeechSupported && (this.useBrowserSpeech || !this.serverSpeechAvailable)) {
            this.$root.globalAudio?.openReader(this, 'device');
            return;
        }
        if (await this.ensureReaderProfileReady())
            this.$root.globalAudio?.openReader(this, 'tts');
    }

    useBrowserAudio() {
        this.useBrowserSpeech = true;
        this.$root.globalAudio?.openReader(this, 'device');
    }

    async useSileroAudio() {
        this.useBrowserSpeech = false;
        if (await this.ensureReaderProfileReady())
            this.$root.globalAudio?.openReader(this, 'tts');
    }

    async listenFromReader(kind) {
        const browserSpeech = kind === 'device';
        if (!browserSpeech && !await this.ensureReaderProfileReady()) return;
        const anchor = readerSpeechUtils.captureSpeechListenAnchor({
            isPagedMode: this.isPagedMode,
            capturePagedAnchor: () => this.capturePagedReflowAnchor(),
            pagedPages: this.pagedPages,
            getPageSearchText: (index) => this.getPagedPageSearchText(index),
            scroller: this.$refs.scroller,
        });
        if (!anchor) {this.$root.stdDialog.alert('Не удалось определить место в тексте'); return;}
        await this.$root.globalAudio?.openReader(this, kind, {...anchor, percent: this.progress.percent});
    }

    readFromAudio(anchor) {
        if (!anchor?.textSnippet) return;
        if (!this.isPagedMode) {
            if (!readerSpeechUtils.scrollScrollerToSpeechAnchor(this.$refs.scroller, anchor)) {
                this.$root.stdDialog.alert('Фрагмент не найден в тексте книги');
                return;
            }
            this.updateCurrentSectionFromScroll();
            this.queuePersistProgress();
            return;
        }
        let pageIndex;
        try {
            pageIndex = readerSpeechUtils.locateSpeechPageForRead({
                pagedPages: this.pagedPages,
                getPageSearchText: (index) => this.getPagedPageSearchText(index),
                anchor,
            });
        } catch {
            this.$root.stdDialog.alert('Фрагмент не найден в тексте книги');
            return;
        }
        const restored = this.restoreReaderReflowAnchor({...anchor, mode: 'paged', pageIndex});
        if (restored) {this.scheduleReaderReflowAnchorHighlight(anchor); this.queuePersistProgress();}
    }

    followReaderAudio(anchor) {
        if (!anchor?.textSnippet || !this.readerHtml) return;
        if (this.isPagedMode) {
            if (this.isPagedBuildPending || !this.pagedPages.length) return;
            let pageIndex;
            try {
                pageIndex = readerSpeechUtils.locateSpeechPageCached({
                    pagedPages: this.pagedPages,
                    getPageSearchText: (index) => this.getPagedPageSearchText(index),
                    anchor,
                });
            } catch {
                return;
            }
            const visiblePages = this.isDualPagedSpread ? 2 : 1;
            if (pageIndex < this.currentPageIndex || pageIndex >= this.currentPageIndex + visiblePages)
                this.setCurrentPagedPage(pageIndex, true);
            return;
        }
        if (!readerSpeechUtils.followSpeechInScrollViewport(this.$refs.scroller, anchor))
            return;
        this.updateCurrentSectionFromScroll();
        this.queuePersistProgress();
    }

    async ensureReaderProfileReady() {
        if (!this.readerProfileWarningVisible)
            return true;

        if (this.readerProfileCanLogin)
            return await this.promptReaderProfileLogin();

        return false;
    }

    async saveBeforeLeavingBook() {
        if (!this.bookUid || this.scanDocument) return;
        // Flush while the route still identifies this book. An offline socket
        // must not hold up navigation until its full request timeout.
        const pending = this.flushProgress();
        if (!pending && !this.markingReadPromise) return;
        let timer;
        try {
            await Promise.race([
                Promise.all([pending, this.markingReadPromise]),
                new Promise(resolve => { timer = setTimeout(resolve, 1000); }),
            ]);
        } finally {
            clearTimeout(timer);
        }
    }

    flushProgress() {
        if (this.saveProgressDebounced && this.saveProgressDebounced.flush)
            this.saveProgressDebounced.flush();
        else
            this.queuePersistProgress();

        return this.progressSavePromise;
    }

    setFollowAppTheme(enabled) {
        return this.applyThemeChoice({followAppTheme: !!enabled});
    }

    setTheme(theme) {
        return this.applyThemeChoice({theme, followAppTheme: false});
    }

    setThemeDraft(patch) {
        this.preferences = {...this.preferences, ...patch};
        if (this.currentProfileReaderPreferences) {
            this.pendingThemeChoice = {...this.pendingThemeChoice, ...patch};
            this.$root.api?.readerThemeSync?.stage(patch.followAppTheme);
        } else {
            this.$store.commit('setSettings', {readerFollowAppTheme: patch.followAppTheme});
        }
    }

    applyThemeChoice(patch) {
        const previousSignature = this.bookUid && this.layoutSignatureForPreferences(this.activePreferences);
        this.setThemeDraft(patch);
        this.savePreferencesDebounced();
        if (this.bookUid && previousSignature !== this.layoutSignatureForPreferences(this.activePreferences))
            this.reflowReaderLayout();
    }

    openReaderBackgroundPicker() {
        const input = this.$refs.readerBackgroundInput;
        if (input && typeof input.click === 'function')
            input.click();
    }

    handleReaderBackgroundUpload(event) {
        const input = event && event.target;
        const file = input && input.files && input.files[0];
        if (!file)
            return;

        if (!['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(String(file.type || '').toLowerCase())) {
            this.$root.stdDialog.alert(this.uiText.backgroundInvalid, this.uiText.error);
            input.value = '';
            return;
        }

        if (file.size > this.readerBackgroundMaxBytes) {
            this.$root.stdDialog.alert(this.uiText.backgroundTooLarge, this.uiText.error);
            input.value = '';
            return;
        }

        const reader = new FileReader();
        reader.onload = () => {
            this.preferences = Object.assign({}, this.preferences, {
                backgroundImage: String(reader.result || ''),
                backgroundImageName: String(file.name || '').slice(0, 120),
            });
            this.savePreferencesDebounced();
        };
        reader.onerror = () => {
            this.$root.stdDialog.alert(this.uiText.backgroundInvalid, this.uiText.error);
        };
        reader.readAsDataURL(file);
        input.value = '';
    }

    clearReaderBackground() {
        if (!this.preferences.backgroundImage && !this.preferences.backgroundImageName)
            return;

        this.preferences = Object.assign({}, this.preferences, {
            backgroundImage: '',
            backgroundImageName: '',
        });
        this.savePreferencesDebounced();
    }

    changeFontSize(delta) {
        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            fontSize: Math.max(14, Math.min(30, this.activePreferences.fontSize + delta)),
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    setFontFamily(fontFamily) {
        const next = this.normalizeFontFamily(fontFamily);
        if (next === this.selectedFontFamily)
            return;

        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({fontFamily: next});
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    changeContentWidth(delta) {
        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({
            contentWidth: Math.max(480, Math.min(2200, this.activePreferences.contentWidth + delta)),
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    changeLineHeight(delta) {
        this.capturePendingReflowAnchor(true);
        const next = Math.round((this.activePreferences.lineHeight + delta) * 100) / 100;
        this.updateActivePreferences({
            lineHeight: Math.max(1.15, Math.min(2.2, next)),
        });
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    setTextShadow(enabled = true) {
        this.updateActivePreferences({
            textShadow: !!enabled,
        });
        this.savePreferencesDebounced();
    }

    setTextAlign(align = 'justify') {
        const next = String(align || '').trim().toLowerCase() === 'left' ? 'left' : 'justify';
        if (next === (this.activePreferences.textAlign || 'justify'))
            return;
        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({textAlign: next});
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    setHyphens(enabled = false) {
        const next = !!enabled;
        if (next === !!this.activePreferences.hyphens)
            return;
        this.capturePendingReflowAnchor(true);
        this.updateActivePreferences({hyphens: next});
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    changeLetterSpacing(delta = 0) {
        this.capturePendingReflowAnchor(true);
        const current = Number(this.activePreferences.letterSpacing || 0) || 0;
        const next = Math.round(Math.max(-0.04, Math.min(0.15, current + delta)) * 100) / 100;
        this.updateActivePreferences({letterSpacing: next === 0 ? 0 : next});
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    changeParagraphIndent(delta = 0) {
        this.capturePendingReflowAnchor(true);
        const current = Number(this.activePreferences.paragraphIndent || 0) || 0;
        const next = Math.round(Math.max(0, Math.min(3, current + delta)) * 10) / 10;
        this.updateActivePreferences({paragraphIndent: next === 0 ? 0 : next});
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }

    changeParagraphSpacing(delta = 0) {
        this.capturePendingReflowAnchor(true);
        const current = Number.isFinite(Number(this.activePreferences.paragraphSpacing))
            ? Number(this.activePreferences.paragraphSpacing)
            : 0.8;
        const next = Math.round(Math.max(0, Math.min(2, current + delta)) * 20) / 20;
        this.updateActivePreferences({paragraphSpacing: next === 0 ? 0 : next});
        this.savePreferencesDebounced();
        this.requestReaderSettingsReflow();
    }
}

export default vueComponent(Reader);
</script>

<style scoped>
.reader-page {
    --q-primary: var(--reader-accent);
    --reader-panel: var(--reader-surface);
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 100%;
    overflow: hidden;
    background:
        linear-gradient(var(--reader-background-overlay, transparent), var(--reader-background-overlay, transparent)),
        var(--reader-background-image, none),
        var(--reader-bg);
    background-attachment: fixed;
    background-position: center;
    background-repeat: no-repeat;
    background-size: cover;
    color: var(--reader-text);
}

.reader-page--immersive {
    cursor: default;
}

.reader-page :deep(.q-field--focused .q-field__control) {
    box-shadow: 0 0 0 3px var(--reader-accent-soft);
}

.reader-page :deep(.q-field.q-field--focused .q-field__control::after) {
    border-color: var(--reader-accent);
}

.reader-toolbar {
    position: sticky;
    top: 0;
    z-index: 12;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 12px;
    padding: 12px 16px;
    border-bottom: 1px solid var(--reader-border);
    background: color-mix(in srgb, var(--reader-surface) 92%, transparent);
    backdrop-filter: blur(10px);
    overflow: visible;
}

.reader-toolbar-main {
    display: grid;
    grid-template-columns: auto minmax(300px, 430px) minmax(96px, max-content) auto;
    align-items: center;
    flex: 1 1 auto;
    gap: 12px;
    width: min(100%, calc(var(--reader-content-width) + 420px));
    max-width: 1280px;
    margin: 0 auto;
    min-width: 0;
}

.reader-back-btn--note-return {
    border: 1px solid color-mix(in srgb, var(--reader-accent) 38%, var(--reader-border));
    border-radius: 14px;
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
    font-weight: 800;
}

.reader-toolbar--home {
    align-items: stretch;
    justify-content: flex-start;
}

.reader-toolbar--home .reader-toolbar-main {
    display: flex;
    width: 100%;
    max-width: none;
    margin: 0;
}

.reader-book-meta {
    min-width: 0;
    width: 100%;
}

.reader-book-title {
    font-size: 18px;
    font-weight: 750;
    line-height: 1.2;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.reader-book-author {
    margin-top: 2px;
    color: var(--reader-muted);
    font-size: 13px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.reader-book-progress {
    margin-top: 6px;
    color: var(--reader-muted);
    font-size: 12px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
}

.reader-book-progress.is-clickable {
    cursor: pointer;
    transition: color 0.18s ease;
}

.reader-book-progress.is-clickable:hover {
    color: var(--reader-accent);
}

.reader-toolbar-quick-actions {
    display: inline-flex;
    align-items: center;
    flex: 0 0 auto;
    gap: 6px;
}

.reader-icon-btn {
    border: 1px solid var(--reader-border);
    background: var(--reader-surface-2);
}

.reader-icon-btn.is-active {
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
}

.reader-toolbar-actions {
    position: absolute;
    top: calc(100% + 8px);
    right: 16px;
    z-index: 45;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 10px;
    box-sizing: border-box;
    width: min(760px, calc(100vw - 32px));
    max-height: min(72vh, 620px);
    margin: 0;
    padding: 12px;
    overflow-x: hidden;
    overflow-y: auto;
    overscroll-behavior: contain;
    contain: none;
    border: 1px solid var(--reader-border);
    border-radius: 18px;
    background: color-mix(in srgb, var(--reader-surface) 96%, var(--reader-bg) 4%);
    box-shadow: 0 20px 48px rgba(0, 0, 0, 0.24);
    backdrop-filter: blur(14px);
    scrollbar-width: thin;
}

.reader-background-input {
    display: none;
}

.reader-controls-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
}

.reader-controls-state {
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    min-width: 0;
}

.reader-rebuild-btn {
    flex: 0 0 auto;
    min-height: 30px;
    padding: 4px 10px;
    border: 1px solid color-mix(in srgb, var(--reader-accent) 36%, var(--reader-border));
    border-radius: 999px;
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
    font-size: 12px;
    font-weight: 800;
}

.reader-controls-body {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 10px;
    width: 100%;
}

.reader-controls-group {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
    padding: 10px;
    border: 1px solid var(--reader-border);
    border-radius: 16px;
    background: color-mix(in srgb, var(--reader-surface) 90%, var(--reader-surface-2) 10%);
}

.reader-controls-group-title {
    font-size: 12px;
    font-weight: 800;
    color: var(--reader-text);
}

.reader-control-field {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
}

.reader-control-label {
    font-size: 11px;
    font-weight: 700;
    color: var(--reader-muted);
    padding-left: 2px;
}

.reader-spacing-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
}

.reader-background-control {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    min-height: 34px;
    padding: 1px;
    border: 1px solid var(--reader-border);
    border-radius: 14px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
}

.reader-background-control :deep(.q-btn) {
    flex: 1 1 0;
    min-height: 30px;
}

.reader-reset-control {
    display: grid;
    gap: 6px;
}

.reader-reset-control :deep(.q-btn) {
    min-height: 34px;
    padding: 3px 10px;
    border: 1px solid var(--reader-border);
    border-radius: 14px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    font-size: 12px;
    font-weight: 650;
    line-height: 1.2;
    letter-spacing: 0;
}

.reader-reset-control :deep(.q-icon) {
    font-size: 18px;
}

.reader-control-hint {
    color: var(--reader-muted);
    font-size: 11px;
    line-height: 1.35;
}

.reader-profile-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: 0 1 auto;
    width: fit-content;
    min-width: 96px;
    max-width: 220px;
    min-height: 34px;
    padding: 6px 10px;
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: var(--reader-surface);
    color: var(--reader-muted);
    font-size: 12px;
    font-weight: 800;
    line-height: 1.1;
    cursor: default;
}

.reader-profile-chip span {
    min-width: 0;
    max-width: 170px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.reader-profile-chip--authorized {
    border-color: color-mix(in srgb, var(--reader-text) 18%, var(--reader-border));
    color: var(--reader-muted);
    background: color-mix(in srgb, var(--reader-surface) 86%, var(--reader-surface-2) 14%);
}

.reader-profile-chip--open {
    border-color: color-mix(in srgb, #60a5fa 30%, var(--reader-border));
    color: color-mix(in srgb, #60a5fa 72%, var(--reader-text));
}

.reader-profile-chip--locked {
    border-color: color-mix(in srgb, var(--reader-accent) 42%, var(--reader-border));
    color: var(--reader-accent);
    cursor: pointer;
}

.reader-profile-chip--missing {
    color: var(--reader-muted);
}

.reader-controls-tabs,
.reader-theme-switch,
.reader-stepper {
    display: inline-flex;
    align-items: center;
    align-content: stretch;
    flex-wrap: wrap;
    gap: 1px;
    padding: 1px;
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: var(--reader-surface-2);
    overflow: hidden;
}

.reader-controls-tabs {
    flex: 1 1 auto;
    min-width: 0;
    background: color-mix(in srgb, var(--reader-surface) 82%, var(--reader-surface-2) 18%);
}

.reader-stepper {
    flex-wrap: nowrap;
}

.reader-controls-tabs :deep(.q-btn),
.reader-theme-switch :deep(.q-btn),
.reader-stepper :deep(.q-btn) {
    min-height: 30px;
    min-width: 30px;
    padding: 3px 7px;
    font-size: 12px;
}

.reader-controls-tabs :deep(.q-btn),
.reader-theme-switch :deep(.q-btn) {
    flex: 1 1 0;
    min-width: 0;
    border-radius: 12px;
}

.reader-theme-switch--themes :deep(.q-btn) {
    flex: 1 1 auto;
}

.reader-follow-theme-toggle {
    margin-top: 6px;
    font-size: 12px;
    color: var(--reader-muted);
}

.reader-stepper :deep(.q-btn--round) {
    padding: 0;
}

.reader-controls-tabs :deep(.q-btn.is-active),
.reader-theme-switch :deep(.q-btn.is-active) {
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
}

.reader-font-select {
    width: 100%;
    min-width: 0;
    max-width: none;
    background: var(--reader-surface-2);
    border: 1px solid var(--reader-border);
    border-radius: 14px;
    color: var(--reader-text);
}

.reader-font-select :deep(.q-field__control) {
    min-height: 32px;
    height: 32px;
    border-radius: 14px;
    color: var(--reader-text);
    padding: 0 8px 0 12px;
    background: transparent;
}

.reader-font-select :deep(.q-field__control::before),
.reader-font-select :deep(.q-field__control::after) {
    display: none;
}

.reader-font-select :deep(.q-field__native),
.reader-font-select :deep(.q-field__append) {
    min-height: 32px;
    color: var(--reader-text);
}

.reader-font-select :deep(.q-field__native) {
    font-size: 12px;
    font-weight: 700;
    line-height: 32px;
    padding: 0;
}

.reader-font-select :deep(.q-field__append) {
    padding-left: 6px;
}

:global(.reader-font-menu) {
    border: 1px solid var(--reader-border);
    border-radius: 14px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    box-shadow: 0 14px 34px rgba(0, 0, 0, 0.28);
    overflow: hidden;
}

:global(.reader-font-menu .q-item) {
    min-height: 34px;
    color: var(--reader-text);
    font-size: 13px;
    font-weight: 700;
}

:global(.reader-font-menu .q-item.q-item--active),
:global(.reader-font-menu .q-item--active .q-item__label) {
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
}

.reader-stepper-value,
.reader-progress-text {
    min-width: 40px;
    text-align: center;
    font-size: 12px;
    font-weight: 700;
    color: var(--reader-muted);
}

.reader-progress-text {
    flex: 0 0 auto;
    padding: 0 2px;
    white-space: nowrap;
}

.reader-loading,
.reader-error {
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
}

.reader-home {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 28px;
}

.reader-home-panel {
    width: min(980px, 100%);
    margin: 0 auto;
}

.reader-home-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 18px;
    margin-bottom: 18px;
}

.reader-home-kicker {
    margin-bottom: 6px;
    color: var(--reader-accent);
    font-size: 12px;
    font-weight: 800;
    text-transform: uppercase;
}

.reader-home-title {
    margin: 0;
    color: var(--reader-text);
    font-size: 30px;
    line-height: 1.15;
}

.reader-home-subtitle {
    margin-top: 8px;
    color: var(--reader-muted);
    font-size: 14px;
}

.reader-home-actions,
.reader-home-book-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
}

.reader-home-theme {
    flex: 0 0 auto;
    justify-content: center;
    margin-left: auto;
}

.reader-home-theme :deep(.q-btn) {
    min-height: 28px;
    padding: 4px 9px;
    font-size: 13px;
    line-height: 1.15;
}

.reader-home-tools {
    display: grid;
    gap: 12px;
    margin-bottom: 14px;
}

.reader-home-tabs {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
}

.reader-home-tab-list {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    min-width: 0;
}

.reader-home-tab-actions {
    display: flex;
    flex: 0 0 auto;
    align-items: center;
    gap: 8px;
}

.reader-home-tab {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-height: 38px;
    padding: 8px 12px;
    border: 1px solid var(--reader-border);
    border-radius: 8px;
    background: var(--reader-surface);
    color: var(--reader-muted);
    font-weight: 800;
    cursor: pointer;
}

.reader-home-tab span {
    min-width: 24px;
    padding: 2px 7px;
    border-radius: 999px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    text-align: center;
    font-size: 12px;
}

.reader-home-tab.is-active {
    border-color: var(--reader-accent);
    color: var(--reader-accent);
}

.reader-home-refresh-btn {
    flex: 0 0 auto;
    width: 42px;
    height: 42px;
    min-height: 42px;
    padding: 0;
}

.reader-home-reset-btn {
    min-height: 42px;
    padding: 6px 12px;
    white-space: nowrap;
}

.reader-home-search-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(180px, 240px);
    gap: 10px;
    align-items: center;
}

.reader-page .reader-home-search :deep(.q-field__control),
.reader-page .reader-home-sort :deep(.q-field__control) {
    min-height: 42px;
    border-radius: 8px;
    background: var(--reader-surface);
    color: var(--reader-text);
}

.reader-home-search :deep(.q-field__native),
.reader-home-search :deep(.q-field__input),
.reader-home-search :deep(.q-field__prepend),
.reader-home-search :deep(.q-field__append),
.reader-home-search :deep(.q-icon),
.reader-home-sort :deep(.q-field__native),
.reader-home-sort :deep(.q-field__input),
.reader-home-sort :deep(.q-field__append),
.reader-home-sort :deep(.q-select__dropdown-icon),
.reader-home-sort :deep(.q-icon) {
    color: var(--reader-muted);
}

.reader-home-search :deep(.q-field__native),
.reader-home-search :deep(.q-field__input),
.reader-home-sort :deep(.q-field__native),
.reader-home-sort :deep(.q-field__input) {
    color: var(--reader-text);
}

.reader-home-search :deep(.q-field__control:hover .q-icon),
.reader-home-search :deep(.q-field--focused .q-icon),
.reader-home-sort :deep(.q-field__control:hover .q-icon),
.reader-home-sort :deep(.q-field--focused .q-icon) {
    color: var(--reader-accent);
}

.reader-home-search :deep(.q-field--outlined .q-field__control::before),
.reader-home-sort :deep(.q-field--outlined .q-field__control::before) {
    border-color: var(--reader-border);
}

.reader-home-search :deep(.q-field--outlined.q-field--focused .q-field__control::after),
.reader-home-sort :deep(.q-field--outlined.q-field--focused .q-field__control::after) {
    border-color: var(--reader-accent);
}

.reader-home-search :deep(.q-field__native::placeholder),
.reader-home-search :deep(.q-field__input::placeholder) {
    color: var(--reader-muted);
    opacity: 0.86;
}

.reader-home-list {
    display: grid;
    gap: 10px;
}

.reader-home-book {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 14px;
    align-items: center;
    padding: 14px;
    border: 1px solid var(--reader-border);
    border-radius: 8px;
    background: var(--reader-surface);
}

.reader-home-book-title {
    color: var(--reader-text);
    font-size: 16px;
    font-weight: 800;
    line-height: 1.25;
}

.reader-home-book-meta {
    margin-top: 4px;
    color: var(--reader-muted);
    font-size: 13px;
}

.reader-home-progress {
    display: grid;
    grid-template-columns: minmax(120px, 1fr) auto;
    gap: 10px;
    align-items: center;
    margin-top: 10px;
    color: var(--reader-muted);
    font-size: 12px;
    font-weight: 800;
}

.reader-home-progress-bar {
    height: 6px;
    overflow: hidden;
    border-radius: 999px;
    background: var(--reader-surface-2);
}

.reader-home-progress-fill {
    height: 100%;
    border-radius: inherit;
    background: var(--reader-accent);
}

.reader-home-action-btn {
    min-height: 38px;
    padding: 6px 12px;
    border: 1px solid var(--reader-border);
    border-radius: 8px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    font-weight: 800;
}

.reader-home-action-btn--primary {
    border-color: color-mix(in srgb, var(--reader-accent) 34%, var(--reader-border));
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
}

.reader-home-action-btn--muted {
    background: transparent;
    color: var(--reader-muted);
}

.reader-home-action-btn--danger {
    border-color: color-mix(in srgb, #c45143 48%, var(--reader-border));
    background: color-mix(in srgb, #c45143 10%, var(--reader-surface-2));
    color: color-mix(in srgb, #c45143 76%, var(--reader-text));
}

.reader-home-action-btn:hover,
.reader-home-action-btn:focus {
    color: var(--reader-accent);
}

.reader-home-state {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 18px;
    border: 1px solid var(--reader-border);
    border-radius: 8px;
    background: var(--reader-surface);
    color: var(--reader-muted);
}

.reader-home-state--empty {
    align-items: flex-start;
}

.reader-home-state--locked {
    flex-wrap: wrap;
}

.reader-home-state--locked > div {
    flex: 1 1 220px;
    min-width: 0;
}

.reader-home-empty-title {
    color: var(--reader-text);
    font-weight: 800;
}

.reader-home-empty-text {
    margin-top: 4px;
    font-size: 13px;
}

.reader-reflow-indicator {
    position: absolute;
    inset: 0;
    z-index: 18;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
    pointer-events: none;
}

.reader-reflow-indicator--compact {
    z-index: 20;
    background: color-mix(in srgb, var(--reader-bg) 18%, transparent);
    backdrop-filter: blur(2px);
}

.reader-reflow-indicator--strong {
    z-index: 22;
    background: color-mix(in srgb, var(--reader-bg) 48%, transparent);
    backdrop-filter: blur(4px);
}

.reader-reflow-card {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: color-mix(in srgb, var(--reader-surface) 94%, transparent);
    color: var(--reader-text);
    box-shadow: 0 14px 30px rgba(0, 0, 0, 0.14);
    backdrop-filter: blur(10px);
    font-size: 13px;
    font-weight: 700;
}

.reader-reflow-card--compact {
    padding: 12px 16px;
    box-shadow: 0 18px 36px rgba(0, 0, 0, 0.18);
}

.reader-reflow-card--loading {
    padding: 14px 18px;
    border-radius: 18px;
    box-shadow: 0 20px 44px rgba(0, 0, 0, 0.18);
    font-size: 14px;
}

.reader-reflow-fade-enter-active,
.reader-reflow-fade-leave-active {
    transition: opacity 0.18s ease, transform 0.18s ease;
}

.reader-reflow-fade-enter-from,
.reader-reflow-fade-leave-to {
    opacity: 0;
    transform: translateY(6px);
}

.reader-debug-panel {
    position: absolute;
    right: 12px;
    bottom: 12px;
    z-index: 26;
    width: min(92vw, 320px);
    padding: 10px 12px;
    border: 1px solid rgba(255, 120, 120, 0.45);
    border-radius: 14px;
    background: rgba(25, 12, 12, 0.88);
    color: #ffe9d8;
    box-shadow: 0 14px 30px rgba(0, 0, 0, 0.24);
    font: 12px/1.35 Consolas, "Courier New", monospace;
    pointer-events: none;
}

.reader-debug-title {
    margin-bottom: 6px;
    color: #ffb38a;
    font-weight: 700;
}

.reader-debug-actions {
    display: flex;
    gap: 6px;
    margin-top: 8px;
    pointer-events: auto;
}

.reader-debug-btn {
    padding: 4px 8px;
    border: 1px solid rgba(255, 179, 138, 0.35);
    border-radius: 8px;
    background: rgba(255, 255, 255, 0.06);
    color: #ffe9d8;
    font: inherit;
    cursor: pointer;
}

.reader-scroll {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
}

.reader-scroll--restoring {
    visibility: hidden;
}

.reader-scroll--paged {
    overflow: clip;
    overflow: hidden;
    scroll-behavior: smooth;
    overscroll-behavior: contain;
    touch-action: none;
}

.reader-scroll--paged-vertical {
    overflow-y: hidden;
    overflow-x: hidden;
    scroll-snap-type: y mandatory;
    touch-action: none;
}

.reader-scroll--paged-horizontal {
    overflow-x: hidden;
    overflow-y: hidden;
    scroll-snap-type: x mandatory;
    scroll-padding-inline: 0;
    touch-action: none;
}

.reader-shell {
    padding: 28px 18px 72px;
}

.reader-shell--paged {
    min-height: 100%;
    box-sizing: border-box;
    overflow: hidden;
    padding:
        var(--reader-page-outer-gap-top, 28px)
        var(--reader-page-outer-gap-right, 18px)
        var(--reader-page-outer-gap-bottom, 28px)
        var(--reader-page-outer-gap-left, 18px);
}

.reader-shell--paged-horizontal {
    display: flex;
    justify-content: flex-start;
    align-items: flex-start;
    width: max-content;
    min-width: 100%;
    padding-inline: 0;
    box-sizing: border-box;
}

.reader-cover-box,
.reader-html :deep(.reader-cover-box) {
    display: flex;
    justify-content: center;
    margin-bottom: 24px;
}

.reader-cover,
.reader-html :deep(.reader-cover) {
    width: 180px;
    max-width: 42vw;
    border-radius: 14px;
    box-shadow: 0 18px 38px rgba(0, 0, 0, 0.18);
}

.reader-body {
    width: min(100%, var(--reader-content-width));
    margin: 0 auto;
    font-family: var(--reader-font-family);
    font-size: var(--reader-font-size);
    line-height: var(--reader-line-height);
}

.reader-body--paged .reader-section,
.reader-body--paged .reader-notes {
    min-height: auto;
    padding-bottom: 0;
}

.reader-body--paged {
    width: 100%;
    max-width: none;
    min-height: auto;
    height: auto;
    max-height: none;
    padding: 0;
    border: 0;
    background: transparent;
    box-shadow: none;
    overflow: visible;
}

.reader-body--paged .reader-html {
    display: block;
    height: auto;
    max-height: none;
    overflow: hidden;
}

.reader-page-sheet {
    display: flex;
    flex-direction: column;
}

.reader-page-sheet .reader-html,
.reader-page-column-sheet .reader-html {
    flex: 1 1 auto;
    min-height: 0;
    height: 100%;
    max-height: 100%;
    box-sizing: border-box;
    overflow: hidden;
    padding-bottom: 0;
}

.reader-page-sheet .reader-html :deep(.reader-page-content),
.reader-page-column-sheet .reader-html :deep(.reader-page-content) {
    display: flow-root;
    min-height: 0;
    padding-bottom: 0;
    box-sizing: border-box;
}

.reader-page-sheet :deep(.reader-page-layout) {
    display: grid;
    align-content: space-between;
    gap: 0.75em;
    grid-template-columns: minmax(0, 1fr);
}

.reader-page-sheet--live :deep(.reader-page-layout) {
    min-height: calc(100% - 2px);
}

.reader-page-sheet :deep(.reader-page-footnotes) {
    display: grid;
    gap: 0.4em;
    border-top: 1px solid var(--reader-border);
    padding-top: 0.55em;
    font-size: 0.82em;
    line-height: 1.4;
    overflow-wrap: anywhere;
}

.reader-page-sheet :deep(.reader-page-footnote) {
    display: flow-root;
}

.reader-page-sheet :deep(.reader-page-footnote :is(.reader-section-block, .reader-section-heading, .reader-paragraph)) {
    min-height: 0;
    margin: 0;
    padding: 0;
    font-size: inherit;
    line-height: inherit;
}

.reader-page-sheet :deep(.reader-page-footnote .reader-paragraph + .reader-paragraph) {
    margin-top: 0.3em;
}

.reader-page-sheet :deep(.reader-page-footnote .reader-section-heading:first-child),
.reader-page-sheet :deep(.reader-page-footnote .reader-section-heading:first-child + .reader-paragraph) {
    display: inline;
}

.reader-page-sheet :deep(.reader-page-footnote .reader-section-heading:first-child) {
    margin-inline-end: 0.4em;
}

.reader-page-sheet :deep(.reader-page-footnote:focus) {
    outline: 1px solid var(--reader-accent);
    outline-offset: -1px;
}

.reader-page-sheet .reader-html :deep(.reader-page-spacer),
.reader-page-column-sheet .reader-html :deep(.reader-page-spacer) {
    height: 0;
    pointer-events: none;
}

.reader-body--paged .reader-html > .reader-page-content > :first-child {
    margin-top: 0;
}

.reader-body--paged .reader-html > .reader-page-content > :last-child {
    margin-bottom: 0;
}

.reader-pages {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: var(--reader-page-gap);
    align-items: center;
    justify-content: flex-start;
    width: 100%;
    height: var(--reader-page-min-height);
    overflow: visible;
}

.reader-page-stage {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: center;
    width: min(100%, var(--reader-page-frame-width));
    max-width: var(--reader-page-frame-width);
    height: var(--reader-page-min-height);
    overflow: visible;
}

.reader-pages--horizontal {
    flex-direction: row;
    gap: 0;
    align-items: center;
    justify-content: center;
}

.reader-page-sheet {
    position: relative;
    width: min(100%, var(--reader-page-frame-width));
    max-width: var(--reader-page-frame-width);
    height: var(--reader-page-min-height);
    padding: var(--reader-page-padding);
    padding-block-start: var(--reader-page-padding-top);
    padding-inline-end: var(--reader-page-padding-right);
    padding-block-end: var(--reader-page-padding-bottom);
    padding-inline-start: var(--reader-page-padding-left);
    box-sizing: border-box;
    border: 1px solid var(--reader-border);
    border-radius: 26px;
    background: color-mix(in srgb, var(--reader-surface) 94%, transparent);
    box-shadow: none;
    background-clip: padding-box;
    scroll-snap-align: start;
    scroll-snap-stop: always;
    overflow: hidden;
    contain: layout paint style;
}

.reader-page-sheet--horizontal {
    flex: 0 0 var(--reader-page-frame-width);
    width: var(--reader-page-frame-width);
    max-width: var(--reader-page-frame-width);
    height: var(--reader-page-min-height);
}

.reader-page-sheet--live {
    position: absolute;
    inset: 0 0 auto;
    margin: 0 auto;
}

.reader-page-stage--waiting .reader-page-sheet--live {
    visibility: hidden;
}

.reader-page-sheet--placeholder {
    position: absolute;
    inset: 0 0 auto;
    margin: 0 auto;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--reader-muted);
}

.reader-page-placeholder {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    max-width: min(360px, 82%);
    padding: 18px 22px;
    border: 1px solid var(--reader-border);
    border-radius: 18px;
    background: color-mix(in srgb, var(--reader-surface) 88%, transparent);
    text-align: center;
}

.reader-page-placeholder-title {
    color: var(--reader-text);
    font-size: 15px;
    font-weight: 800;
}

.reader-page-placeholder-text {
    font-size: 13px;
    font-weight: 650;
}

.reader-page-sheet--dual {
    padding: 0;
    border: 0;
    border-radius: 0;
    background: transparent;
    contain: layout paint style;
}

.reader-page-spread {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    width: 100%;
    height: 100%;
}

.reader-page-column-sheet {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    height: 100%;
    padding: var(--reader-page-padding);
    padding-block-start: var(--reader-page-padding-top);
    padding-inline-end: var(--reader-page-padding-right);
    padding-block-end: var(--reader-page-padding-bottom);
    padding-inline-start: var(--reader-page-padding-left);
    box-sizing: border-box;
    border: 1px solid var(--reader-border);
    border-radius: 26px;
    background: color-mix(in srgb, var(--reader-surface) 94%, transparent);
    overflow: hidden;
    contain: layout paint style;
}

.reader-page-sheet--padding-preview-top::after,
.reader-page-sheet--padding-preview-bottom::after,
.reader-page-sheet--padding-preview-left::after,
.reader-page-sheet--padding-preview-right::after {
    content: "";
    position: absolute;
    pointer-events: none;
    z-index: 2;
    border-radius: inherit;
    background:
        repeating-linear-gradient(
            45deg,
            color-mix(in srgb, var(--reader-accent) 20%, transparent) 0 8px,
            color-mix(in srgb, var(--reader-accent) 7%, transparent) 8px 16px
        );
    box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--reader-accent) 28%, transparent);
}

.reader-page-sheet--padding-preview-top::after {
    inset: 0 0 auto;
    height: var(--reader-page-padding-top);
    border-bottom-left-radius: 0;
    border-bottom-right-radius: 0;
}

.reader-page-sheet--padding-preview-bottom::after {
    inset: auto 0 0;
    height: var(--reader-page-padding-bottom);
    border-top-left-radius: 0;
    border-top-right-radius: 0;
}

.reader-page-sheet--padding-preview-left::after {
    inset: 0 auto 0 0;
    width: var(--reader-page-padding-left);
    border-top-right-radius: 0;
    border-bottom-right-radius: 0;
}

.reader-page-sheet--padding-preview-right::after {
    inset: 0 0 0 auto;
    width: var(--reader-page-padding-right);
    border-top-left-radius: 0;
    border-bottom-left-radius: 0;
}

.reader-page-sheet.reader-reflow-anchor-highlight,
.reader-page-column-sheet.reader-reflow-anchor-highlight,
.reader-html :deep(.reader-reflow-anchor-highlight) {
    position: relative;
    border-radius: 10px;
    animation: reader-reflow-anchor-pulse 4.2s ease-out both;
}

.reader-html :deep(.reader-reflow-anchor-highlight) {
    box-decoration-break: clone;
    -webkit-box-decoration-break: clone;
}

@keyframes reader-reflow-anchor-pulse {
    0% {
        background-color: color-mix(in srgb, var(--reader-accent) 30%, transparent);
        box-shadow:
            0 0 0 4px color-mix(in srgb, var(--reader-accent) 24%, transparent),
            0 0 22px color-mix(in srgb, var(--reader-accent) 30%, transparent);
    }
    55% {
        background-color: color-mix(in srgb, var(--reader-accent) 16%, transparent);
        box-shadow:
            0 0 0 2px color-mix(in srgb, var(--reader-accent) 14%, transparent),
            0 0 14px color-mix(in srgb, var(--reader-accent) 16%, transparent);
    }
    100% {
        background-color: transparent;
        box-shadow: none;
    }
}

.reader-page-column-sheet--empty {
    opacity: 0.38;
}

.reader-page-sheet--measure {
    position: absolute;
    inset: 0;
    margin: auto;
    width: min(100%, var(--reader-page-measure-frame-width));
    max-width: var(--reader-page-measure-frame-width);
    visibility: hidden;
    pointer-events: none;
    z-index: -1;
    filter: none;
}

.reader-page-slide-x-forward-enter-active,
.reader-page-slide-x-forward-leave-active,
.reader-page-slide-x-back-enter-active,
.reader-page-slide-x-back-leave-active,
.reader-page-slide-y-forward-enter-active,
.reader-page-slide-y-forward-leave-active,
.reader-page-slide-y-back-enter-active,
.reader-page-slide-y-back-leave-active {
    position: absolute;
    inset: 0;
    transition: opacity var(--reader-page-transition-duration, 180ms) ease, transform var(--reader-page-transition-duration, 180ms) cubic-bezier(.2, .75, .3, 1);
    will-change: opacity, transform;
}

.reader-page-slide-x-forward-enter-from,
.reader-page-slide-y-forward-enter-from,
.reader-page-slide-x-back-enter-from,
.reader-page-slide-y-back-enter-from,
.reader-page-slide-x-forward-leave-to,
.reader-page-slide-y-forward-leave-to,
.reader-page-slide-x-back-leave-to,
.reader-page-slide-y-back-leave-to {
    opacity: var(--reader-page-enter-opacity, 0);
    transform: scale(var(--reader-page-enter-scale, 1));
}

.reader-page-slide-x-forward-enter-from,
.reader-page-slide-x-back-leave-to {
    transform: translateX(var(--reader-page-shift-x, 10px)) scale(var(--reader-page-enter-scale, 1));
}

.reader-page-slide-x-back-enter-from,
.reader-page-slide-x-forward-leave-to {
    transform: translateX(calc(var(--reader-page-shift-x, 10px) * -1)) scale(var(--reader-page-enter-scale, 1));
}

.reader-page-slide-y-forward-enter-from,
.reader-page-slide-y-back-leave-to {
    transform: translateY(var(--reader-page-shift-y, 8px)) scale(var(--reader-page-enter-scale, 1));
}

.reader-page-slide-y-back-enter-from,
.reader-page-slide-y-forward-leave-to {
    transform: translateY(calc(var(--reader-page-shift-y, 8px) * -1)) scale(var(--reader-page-enter-scale, 1));
}

.reader-body--paged .reader-section,
.reader-body--paged .reader-notes,
.reader-body--paged .reader-progress-bar,
.reader-body--paged .reader-contents-inline,
.reader-body--paged .reader-series,
.reader-body--paged .reader-heading,
.reader-body--paged .reader-subheading,
.reader-body--paged .reader-image-block,
.reader-body--paged .reader-cover-box,
.reader-body--paged .reader-html :deep(.reader-section),
.reader-body--paged .reader-html :deep(.reader-notes),
.reader-body--paged .reader-html :deep(.reader-progress-bar),
.reader-body--paged .reader-html :deep(.reader-contents-inline),
.reader-body--paged .reader-html :deep(.reader-series),
.reader-body--paged .reader-html :deep(.reader-heading),
.reader-body--paged .reader-html :deep(.reader-subheading),
.reader-body--paged .reader-html :deep(.reader-image-block),
.reader-body--paged .reader-html :deep(.reader-cover-box) {
    break-inside: avoid;
}

.reader-series,
.reader-html :deep(.reader-series) {
    color: var(--reader-muted);
    font-size: 0.92em;
    font-weight: 650;
}

.reader-heading,
.reader-html :deep(.reader-heading) {
    margin: 10px 0 0;
    font-size: clamp(28px, 4vw, 40px);
    line-height: 1.06;
}

.reader-subheading,
.reader-html :deep(.reader-subheading) {
    margin-top: 10px;
    color: var(--reader-muted);
    font-size: 0.98em;
}

.reader-opening-title,
.reader-html :deep(.reader-opening-title) {
    margin: 0 0 18px;
    font-size: 1.22em;
    font-weight: 700;
    line-height: 1.35;
}

.reader-html :deep(.reader-section-block) {
    margin-top: 18px;
}

.reader-body--paged .reader-html :deep(.reader-section-block + .reader-section-block) {
    break-before: page;
    page-break-before: always;
}

.reader-body--paged-horizontal .reader-html :deep(.reader-section-block + .reader-section-block) {
    break-before: column;
    page-break-before: auto;
}

.reader-html :deep(.reader-section-heading) {
    margin: 1.3em 0 0.55em;
    line-height: 1.18;
}

.reader-html :deep(.reader-subtitle) {
    margin: 1em 0 0.5em;
    line-height: 1.25;
}

.reader-html :deep(.reader-epigraph),
.reader-html :deep(.reader-cite) {
    margin: 1.1em 0;
    padding: 0.4em 0 0.4em 1.1em;
    border-left: 3px solid var(--reader-border);
    color: var(--reader-muted);
}

.reader-html :deep(.reader-epigraph-author) {
    margin-top: 0.55em;
    text-align: right;
    font-size: 0.92em;
}

.reader-html :deep(.reader-poem),
.reader-html :deep(.reader-stanza) {
    margin: 1em 0;
}

.reader-html :deep(.reader-image-block) {
    margin: 1.1em 0;
    text-align: center;
}

.reader-html :deep(.reader-empty-line) {
    height: 1em;
}

.reader-contents-inline {
    margin: 22px 0 0;
    padding: 14px 16px;
    border: 1px solid var(--reader-border);
    border-radius: 18px;
    background: color-mix(in srgb, var(--reader-surface) 82%, transparent);
}

.reader-contents-inline-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
}

.reader-contents-inline-title {
    font-size: 14px;
    font-weight: 750;
    color: var(--reader-muted);
}

.reader-contents-toggle {
    padding: 6px 10px;
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    font-size: 12px;
    font-weight: 700;
    cursor: pointer;
}

.reader-contents-inline-list {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 12px;
}

.reader-contents-chip {
    padding: 8px 12px;
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    cursor: pointer;
}

.reader-progress-bar {
    margin: 20px 0 28px;
    width: 100%;
    height: 6px;
    border-radius: 999px;
    background: var(--reader-surface-2);
    overflow: hidden;
}

.reader-progress-bar-fill {
    height: 100%;
    background: linear-gradient(90deg, var(--reader-accent), color-mix(in srgb, var(--reader-accent) 72%, white));
}

.reader-html {
    color: var(--reader-text);
}

.reader-html :deep(h1),
.reader-html :deep(h2),
.reader-html :deep(h3),
.reader-html :deep(h4) {
    line-height: 1.15;
    margin: 1.45em 0 0.5em;
}

.reader-html :deep(.reader-anchored-heading) {
    scroll-margin-top: 84px;
}

.reader-html :deep(.reader-inline-link) {
    color: var(--reader-accent);
    font-weight: 700;
    text-decoration: none;
}

.reader-html :deep(a.reader-inline-link) {
    cursor: pointer;
}

.reader-html :deep(a.reader-inline-link:hover) {
    text-decoration: underline;
}

.reader-html :deep(p),
.reader-paragraph {
    margin: var(--reader-paragraph-spacing, 0.8em) 0;
    text-align: var(--reader-text-align, justify);
    text-indent: var(--reader-paragraph-indent, 0);
    letter-spacing: var(--reader-letter-spacing, 0);
    hyphens: var(--reader-hyphens, manual);
    -webkit-hyphens: var(--reader-hyphens, manual);
}

.reader-body--paged .reader-html :deep(p),
.reader-body--paged .reader-paragraph {
    margin: var(--reader-paged-paragraph-spacing, 0.42em) 0;
}

.reader-html :deep(mark.reader-highlight) {
    color: inherit;
    border-radius: 3px;
    padding: 0 2px;
    cursor: pointer;
    box-decoration-break: clone;
    -webkit-box-decoration-break: clone;
}

.reader-html :deep(mark.reader-highlight--yellow) {
    background: rgba(246, 213, 92, 0.34);
    border-bottom: 1.5px solid rgba(212, 168, 22, 0.65);
}

.reader-html :deep(mark.reader-highlight--green) {
    background: rgba(103, 197, 135, 0.30);
    border-bottom: 1.5px solid rgba(52, 162, 92, 0.65);
}

.reader-html :deep(mark.reader-highlight--blue) {
    background: rgba(99, 169, 245, 0.30);
    border-bottom: 1.5px solid rgba(52, 128, 214, 0.65);
}

.reader-html :deep(mark.reader-highlight--pink) {
    background: rgba(242, 138, 178, 0.30);
    border-bottom: 1.5px solid rgba(204, 78, 128, 0.65);
}

.reader-html :deep(mark.reader-highlight--purple) {
    background: rgba(181, 142, 242, 0.32);
    border-bottom: 1.5px solid rgba(132, 86, 214, 0.65);
}

.reader-theme--eink .reader-html :deep(mark.reader-highlight) {
    background: rgba(0, 0, 0, 0.09);
    border-bottom: 2px solid currentColor;
}

.reader-dialog-header-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
}

.reader-color-filter {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 10px;
}

.reader-color-filter__chip {
    padding: 2px 10px;
    border-radius: 999px;
    border: 1px solid var(--reader-border);
    background: transparent;
    color: var(--reader-text);
    font-size: 12px;
    cursor: pointer;
}

.reader-color-filter__chip.is-active {
    background: var(--reader-accent);
    border-color: var(--reader-accent);
    color: #fff;
}

.reader-color-filter__dot {
    width: 20px;
    height: 20px;
    border-radius: 50%;
    border: 2px solid transparent;
    cursor: pointer;
    padding: 0;
}

.reader-color-filter__dot.is-active {
    border-color: var(--reader-text);
    box-shadow: 0 0 0 2px var(--reader-panel);
}

.reader-bookmark-color-dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    flex: 0 0 10px;
    align-self: center;
}

.reader-bookmark-edit {
    opacity: 0.72;
}

.reader-bookmark-edit:hover {
    opacity: 1;
}

.reader-compose-colors {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    margin: 8px 0 10px;
}

.reader-compose-colors__label {
    font-size: 12px;
    opacity: 0.8;
}

.reader-compose-colors__row {
    display: inline-flex;
    align-items: center;
    gap: 6px;
}

.reader-body--paged .reader-html :deep(.reader-section-heading) {
    margin: 0.9em 0 0.38em;
}

.reader-body--paged .reader-html :deep(.reader-subtitle) {
    margin: 0.75em 0 0.35em;
}

.reader-html :deep(blockquote) {
    margin: 1.2em 0;
    padding-left: 1em;
    border-left: 3px solid var(--reader-border);
    color: var(--reader-muted);
}

.reader-html :deep(img),
.reader-inline-image {
    display: block;
    max-width: min(100%, 680px);
    height: auto;
    margin: 18px auto;
    border-radius: 12px;
    box-shadow: 0 12px 28px rgba(0, 0, 0, 0.16);
}

.reader-body--paged .reader-cover,
.reader-body--paged .reader-html :deep(.reader-cover) {
    width: 180px;
    max-width: min(100%, 320px);
    max-height: var(--reader-page-media-max-height);
    aspect-ratio: var(--reader-cover-aspect, auto);
    object-fit: contain;
}

.reader-body--paged .reader-html :deep(img),
.reader-body--paged .reader-inline-image {
    width: auto;
    max-width: 100%;
    max-height: var(--reader-page-media-max-height);
    object-fit: contain;
}

.reader-html :deep(img[data-reader-image-sized]) {
    width: min(var(--reader-image-width), 100%, 680px);
    aspect-ratio: var(--reader-image-ratio);
}

.reader-html :deep(img[data-reader-lazy]) {
    object-fit: contain;
}

.reader-body--paged .reader-html :deep(img[data-reader-image-sized]) {
    width: min(var(--reader-image-width), 100%, calc(var(--reader-page-media-max-height) * var(--reader-image-ratio)));
}

.reader-body--paged .reader-html :deep(img[data-reader-image-pending]) {
    /* Keep the same box before and after a late decode. */
    width: 100%;
    height: var(--reader-page-media-max-height);
}

.reader-notes {
    margin-top: 2.5em;
    padding-top: 1.5em;
    border-top: 1px solid var(--reader-border);
}

.reader-mobile-footer {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 8px calc(8px + env(safe-area-inset-bottom));
    border-top: 0;
    background: linear-gradient(to top, color-mix(in srgb, var(--reader-bg) 96%, transparent), transparent);
}

.reader-compact-build-overlay {
    position: absolute;
    right: 8px;
    bottom: calc(10px + env(safe-area-inset-bottom));
    left: 8px;
    z-index: 18;
    display: flex;
    justify-content: center;
    pointer-events: none;
}

.reader-compact-build-overlay--above-chrome {
    bottom: calc(96px + env(safe-area-inset-bottom));
}

.reader-compact-build-overlay .reader-status-bar {
    width: min(100%, 520px);
    flex-wrap: nowrap;
}

.reader-desktop-footer {
    display: flex;
    justify-content: center;
    flex: 0 0 auto;
    padding: 6px 16px 12px;
    background: linear-gradient(to top, color-mix(in srgb, var(--reader-bg) 94%, transparent), transparent);
}

.reader-desktop-footer--edge {
    justify-content: flex-end;
}

.reader-status-bar--desktop {
    justify-content: center;
    min-width: 180px;
    max-width: min(620px, 100%);
}

.reader-mobile-bar {
    display: flex;
    gap: 6px;
    padding: 4px;
    border: 1px solid var(--reader-border);
    border-radius: 22px;
    background: color-mix(in srgb, var(--reader-surface) 88%, var(--reader-bg) 12%);
    box-shadow:
        0 16px 34px rgba(0, 0, 0, 0.18),
        inset 0 1px 0 rgba(255, 255, 255, 0.3);
    backdrop-filter: blur(12px);
}

.reader-mobile-btn {
    flex: 1 1 0;
    min-width: 0;
    min-height: 64px;
    padding: 6px 4px 8px;
    border: 1px solid color-mix(in srgb, var(--reader-border) 78%, var(--reader-surface) 22%);
    border-radius: 16px;
    background:
        linear-gradient(
            to bottom,
            color-mix(in srgb, var(--reader-surface) 92%, white 8%) 0%,
            color-mix(in srgb, var(--reader-surface-2) 92%, var(--reader-surface) 8%) 100%
        );
    color: var(--reader-text);
    box-shadow:
        0 6px 14px rgba(0, 0, 0, 0.08),
        inset 0 1px 0 rgba(255, 255, 255, 0.34);
}

.reader-mobile-btn :deep(.q-btn__content) {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 5px;
    width: 100%;
    min-width: 0;
    min-height: 100%;
    line-height: 1.08;
    overflow: hidden;
}

.reader-mobile-btn :deep(.q-icon) {
    font-size: 19px;
    margin: 0;
}

.reader-mobile-btn :deep(.block),
.reader-mobile-btn-label {
    display: block;
    width: 100%;
    min-width: 0;
    max-width: 100%;
    font-size: 10.5px;
    font-weight: 760;
    letter-spacing: 0;
    text-align: center;
    text-wrap: balance;
    white-space: normal;
    overflow-wrap: normal;
    word-break: normal;
    hyphens: none;
}

.reader-mobile-btn.is-active {
    border-color: color-mix(in srgb, var(--reader-accent) 36%, var(--reader-border));
    background:
        linear-gradient(
            to bottom,
            color-mix(in srgb, var(--reader-accent-soft) 82%, var(--reader-surface) 18%) 0%,
            color-mix(in srgb, var(--reader-accent-soft) 58%, var(--reader-surface-2) 42%) 100%
        );
    color: var(--reader-accent);
    box-shadow:
        0 8px 18px rgba(0, 0, 0, 0.12),
        inset 0 1px 0 rgba(255, 255, 255, 0.3);
}

.reader-status-bar {
    display: flex;
    justify-content: space-between;
    align-items: center;
    flex-wrap: wrap;
    gap: 12px;
    padding: var(--reader-status-padding-y, 4px) var(--reader-status-padding-x, 10px);
    border: 1px solid color-mix(in srgb, var(--reader-border) 72%, var(--reader-surface-2));
    border-radius: 999px;
    background: color-mix(in srgb, var(--reader-surface-2) 96%, transparent);
    color: var(--reader-muted);
    font-size: var(--reader-status-font-size, 12px);
    font-weight: 700;
    box-shadow: 0 8px 16px rgba(0, 0, 0, 0.08);
    backdrop-filter: blur(10px);
}

.reader-status-main {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.reader-mobile-footer .reader-status-main {
    flex-basis: 0;
}

.reader-status-clock {
    flex: 0 0 auto;
    color: var(--reader-text);
    font-variant-numeric: tabular-nums;
}

.reader-status-progress {
    flex: 1 0 100%;
    height: var(--reader-status-progress-height, 4px);
    border-radius: 999px;
    background: color-mix(in srgb, var(--reader-muted) 20%, transparent);
    overflow: hidden;
}

.reader-status-bar--progress-side .reader-status-progress {
    flex: 0 0 clamp(86px, 18vw, 150px);
    order: 8;
}

.reader-status-progress div {
    height: 100%;
    border-radius: inherit;
    background: var(--reader-accent);
}

.reader-status-bar-spinner {
    flex: 0 0 auto;
    opacity: 0.9;
}

.reader-dialog {
    width: min(92vw, 420px);
    max-height: 85vh;
    border-radius: 22px;
    background: var(--reader-surface) !important;
    color: var(--reader-text) !important;
    box-shadow: 0 24px 56px rgba(0, 0, 0, 0.26);
}

.reader-overlay-panel {
    position: absolute;
    top: 76px;
    right: 14px;
    z-index: 35;
    width: min(92vw, 420px);
    max-height: calc(100vh - 120px);
    border: 1px solid var(--reader-border);
    border-radius: 22px;
    overflow: hidden;
    background: var(--reader-surface);
    color: var(--reader-text);
    box-shadow: 0 24px 56px rgba(0, 0, 0, 0.26);
}

.std-dialog-card--reader :deep(.q-btn),
.std-dialog-card--reader :deep(.q-icon),
.std-dialog-card--reader :deep(.q-field__native),
.std-dialog-card--reader :deep(.q-field__input),
.std-dialog-card--reader :deep(.q-field__label),
.std-dialog-card--reader :deep(.q-field__marginal),
.std-dialog-card--reader :deep(.q-field__control) {
    color: var(--reader-text);
}

.reader-toolbar,
.reader-home {
    text-shadow: none !important;
}

.std-dialog-card--reader :deep(.q-field__control) {
    background: var(--reader-surface-2);
}

.reader-dialog--contents {
    overflow: hidden;
}

.reader-dialog-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 14px 16px;
    border-bottom: 1px solid var(--reader-border);
}

.reader-dialog-heading {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
}

.reader-dialog-title {
    min-width: 0;
    font-size: 18px;
    font-weight: 750;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

.reader-dialog-body {
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-height: calc(85vh - 64px);
    overflow: auto;
    padding: 12px;
}

.reader-dialog-link {
    padding: 12px 14px;
    border: 1px solid var(--reader-border);
    border-radius: 14px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    text-align: left;
    cursor: pointer;
}

.reader-dialog-link--feature {
    display: grid;
    grid-template-columns: 22px minmax(0, 1fr) 18px;
    align-items: center;
    gap: 10px;
    border-color: color-mix(in srgb, var(--reader-accent) 34%, var(--reader-border));
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
    font-weight: 800;
}

.reader-dialog-link--feature .q-icon:last-child {
    justify-self: end;
}

.reader-dialog-separator {
    height: 1px;
    margin: 4px 2px;
    background: var(--reader-border);
}

.reader-dialog-body--annotation {
    gap: 0;
}

.reader-annotation-html {
    min-width: 0;
    padding: 0 4px 10px;
    overflow-wrap: anywhere;
    user-select: text;
}

.reader-annotation-html :deep(p:first-child),
.reader-annotation-html :deep(blockquote:first-child) {
    margin-top: 0;
}

.reader-annotation-html :deep(p:last-child),
.reader-annotation-html :deep(blockquote:last-child) {
    margin-bottom: 0;
}

.reader-dialog-link--bookmark {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 56px 36px;
    align-items: start;
    gap: 10px;
}

.reader-dialog-link-text {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
}

.reader-dialog-link-subtext {
    color: var(--reader-muted);
    font-size: 11px;
    line-height: 1.35;
}

.reader-dialog-link-meta {
    min-width: 56px;
    align-self: start;
    text-align: right;
    color: var(--reader-muted);
    font-size: 12px;
    font-weight: 700;
}

.reader-bookmark-delete {
    align-self: start;
    justify-self: end;
    color: var(--reader-muted);
}

.reader-dialog-link.is-active {
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
}

.reader-dialog-tabs {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
}

.reader-dialog-tab {
    padding: 8px 12px;
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
    font-size: 12px;
    font-weight: 700;
    cursor: pointer;
}

.reader-dialog-tab.is-active {
    background: var(--reader-accent-soft);
    color: var(--reader-accent);
}

.reader-continue-card {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 14px;
    border: 1px solid var(--reader-border);
    border-radius: 16px;
    background: var(--reader-surface-2);
}

.reader-continue-title {
    font-size: 15px;
    font-weight: 750;
}

.reader-continue-meta,
.reader-continue-updated,
.reader-dialog-empty {
    color: var(--reader-muted);
    font-size: 12px;
}

.reader-help-intro {
    margin-bottom: 12px;
    color: var(--reader-muted);
    font-size: 13px;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.04em;
}

.reader-help-item {
    padding: 12px 14px;
    border: 1px solid var(--reader-border);
    border-radius: 16px;
    background: color-mix(in srgb, var(--reader-surface-2) 86%, transparent);
    line-height: 1.45;
}

.reader-help-item + .reader-help-item {
    margin-top: 10px;
}

.reader-search-toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
}

.reader-search-toolbar :deep(.q-btn) {
    min-height: 34px;
    padding: 4px 10px;
    font-size: 13px;
    font-weight: 650;
    line-height: 1.2;
}

.reader-search-toolbar :deep(.q-icon) {
    font-size: 18px;
}

.reader-search-meta {
    margin-top: 6px;
    color: var(--reader-muted);
    font-size: 12px;
}

.reader-html :deep(.reader-search-hit) {
    padding: 0.04em 0.14em;
    border-radius: 0.28em;
    background: color-mix(in srgb, var(--reader-accent) 28%, transparent);
    color: inherit;
}

.reader-continue-actions,
.reader-compose-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
}

.reader-inline-action-btn {
    border: 1px solid var(--reader-border);
    border-radius: 999px;
    background: var(--reader-surface-2);
    color: var(--reader-text);
}

.reader-compose-input :deep(.q-field__control),
.reader-compose-input :deep(.q-field__marginal),
.reader-compose-input :deep(.q-field__native),
.reader-compose-input :deep(.q-field__input) {
    color: var(--reader-text);
}

.reader-compose-input :deep(.q-field__control) {
    background: var(--reader-surface-2);
}

.reader-compose-input :deep(.q-field__label),
.reader-compose-input :deep(.q-field__bottom) {
    color: var(--reader-muted);
}

.reader-dialog-link-note {
    color: var(--reader-text);
    font-size: 12px;
    line-height: 1.45;
    font-weight: 600;
}

.reader-dialog--composer {
    width: min(92vw, 520px);
}

.reader-replacement-body,
.reader-replacement-search {
    gap: 12px;
}

.reader-replacement-search,
.reader-replacement-result {
    display: flex;
    flex-direction: column;
}

.reader-replacement-result {
    gap: 4px;
    overflow-wrap: anywhere;
}

.reader-replacement-result--selected {
    border-color: var(--reader-text);
    box-shadow: inset 0 0 0 1px var(--reader-text);
}

.reader-replacement-hint,
.reader-replacement-result span {
    color: var(--reader-muted);
    font-size: 13px;
}

.reader-replacement-error {
    color: var(--reader-text);
    border-left: 3px solid currentColor;
    padding: 8px 12px;
}

.reader-compose-title {
    font-size: 14px;
    font-weight: 750;
}

.reader-compose-excerpt {
    padding: 10px 12px;
    border-left: 3px solid var(--reader-border);
    background: color-mix(in srgb, var(--reader-surface-2) 86%, transparent);
    color: var(--reader-muted);
    line-height: 1.55;
}

.reader-theme-dark {
    --reader-bg: #12171b;
    --reader-surface: #182127;
    --reader-surface-2: #222c33;
    --reader-text: #edf2f5;
    --reader-muted: #9db0bc;
    --reader-border: rgba(157, 176, 188, 0.22);
    --reader-accent: #5eead4;
    --reader-accent-soft: rgba(94, 234, 212, 0.12);
}

.reader-theme-oled {
    --reader-bg: #000000;
    --reader-surface: #0a0c0f;
    --reader-surface-2: #14181e;
    --reader-text: #d6dbe0;
    --reader-muted: #8a96a3;
    --reader-border: rgba(150, 166, 184, 0.2);
    --reader-accent: #58b4ff;
    --reader-accent-soft: rgba(88, 180, 255, 0.14);
}

.reader-theme-warm-dark {
    --reader-bg: #1a140f;
    --reader-surface: #231b14;
    --reader-surface-2: #2f241b;
    --reader-text: #e8dac4;
    --reader-muted: #b59f84;
    --reader-border: rgba(210, 180, 144, 0.2);
    --reader-accent: #e5a467;
    --reader-accent-soft: rgba(229, 164, 103, 0.14);
}

.reader-theme-sepia {
    --reader-bg: #f4ecdd;
    --reader-surface: #fbf6ec;
    --reader-surface-2: #efe4d2;
    --reader-text: #402f20;
    --reader-muted: #7c6855;
    --reader-border: rgba(64, 47, 32, 0.16);
    --reader-accent: #b76a2c;
    --reader-accent-soft: rgba(183, 106, 44, 0.12);
}

.reader-theme-light {
    --reader-bg: #f7fafc;
    --reader-surface: #ffffff;
    --reader-surface-2: #eef3f7;
    --reader-text: #1f2a33;
    --reader-muted: #60707d;
    --reader-border: rgba(96, 112, 125, 0.18);
    --reader-accent: #0f9f8f;
    --reader-accent-soft: rgba(15, 159, 143, 0.12);
}

.reader-theme-eink {
    --reader-bg: var(--reader-eink-bg, #f3f3ee);
    --reader-surface: var(--reader-eink-surface, #fbfbf7);
    --reader-surface-2: var(--reader-eink-surface-2, #efefe8);
    --reader-text: var(--reader-eink-text, #111111);
    --reader-muted: var(--reader-eink-muted, #555555);
    --reader-border: var(--reader-eink-border, rgba(17, 17, 17, 0.14));
    --reader-accent: var(--reader-eink-text, #111111);
    --reader-accent-soft: var(--reader-eink-accent-soft, rgba(17, 17, 17, 0.08));
}

.reader-theme-eink .reader-inline-image,
.reader-theme-eink .reader-page-sheet,
.reader-theme-eink .reader-mobile-bar,
.reader-theme-eink .reader-status-bar,
.reader-theme-eink .reader-dialog,
.reader-theme-eink .reader-overlay-panel {
    box-shadow: none;
}

.reader-theme-eink .reader-mobile-bar,
.reader-theme-eink .reader-status-bar {
    backdrop-filter: none;
}

.reader-theme-sepia .reader-mobile-footer,
.reader-theme-light .reader-mobile-footer,
.reader-theme-sepia .reader-desktop-footer,
.reader-theme-light .reader-desktop-footer {
    background:
        linear-gradient(
            to top,
            color-mix(in srgb, var(--reader-bg) 90%, var(--reader-surface-2) 10%) 0%,
            color-mix(in srgb, var(--reader-bg) 84%, var(--reader-surface) 16%) 28%,
            color-mix(in srgb, var(--reader-bg) 90%, transparent) 62%,
            transparent 100%
        );
    gap: 10px;
    padding-top: 14px;
    box-shadow:
        inset 0 1px 0 color-mix(in srgb, var(--reader-text) 12%, transparent),
        inset 0 12px 24px color-mix(in srgb, var(--reader-bg) 82%, transparent);
}

.reader-theme-sepia .reader-status-bar,
.reader-theme-light .reader-status-bar {
    border-color: color-mix(in srgb, var(--reader-border) 70%, var(--reader-text) 30%);
    box-shadow:
        0 14px 24px rgba(0, 0, 0, 0.16),
        0 -2px 8px rgba(255, 255, 255, 0.22),
        inset 0 1px 0 rgba(255, 255, 255, 0.5);
}

.reader-theme-sepia .reader-mobile-bar,
.reader-theme-light .reader-mobile-bar {
    border-color: color-mix(in srgb, var(--reader-border) 82%, var(--reader-text) 18%);
    box-shadow:
        0 16px 30px rgba(0, 0, 0, 0.16),
        0 -1px 0 rgba(255, 255, 255, 0.24),
        inset 0 1px 0 rgba(255, 255, 255, 0.42);
}

.reader-theme-sepia .reader-mobile-footer,
.reader-theme-sepia .reader-desktop-footer {
    background:
        linear-gradient(
            to top,
            color-mix(in srgb, var(--reader-bg) 84%, var(--reader-surface-2) 16%) 0%,
            color-mix(in srgb, var(--reader-bg) 76%, var(--reader-surface) 24%) 28%,
            color-mix(in srgb, var(--reader-bg) 88%, transparent) 62%,
            transparent 100%
        );
}

.reader-theme-sepia .reader-status-bar {
    color: color-mix(in srgb, var(--reader-text) 88%, var(--reader-muted));
    background: color-mix(in srgb, var(--reader-surface-2) 82%, var(--reader-text) 18%);
}

.reader-theme-sepia .reader-mobile-bar {
    background: color-mix(in srgb, var(--reader-surface) 84%, var(--reader-bg) 16%);
}

.reader-theme-light .reader-status-bar {
    color: color-mix(in srgb, var(--reader-text) 84%, var(--reader-muted));
    background: color-mix(in srgb, var(--reader-surface-2) 84%, var(--reader-text) 16%);
}

.reader-theme-light .reader-mobile-bar {
    background: color-mix(in srgb, var(--reader-surface) 86%, var(--reader-bg) 14%);
}

.reader-page--transparent-pages .reader-page-sheet:not(.reader-page-sheet--measure):not(.reader-page-sheet--dual),
.reader-page--transparent-pages .reader-page-column-sheet {
    border-color: color-mix(in srgb, var(--reader-border) 52%, transparent);
    background: transparent !important;
    box-shadow: none;
    backdrop-filter: none;
}

.reader-page--text-shadow.reader-page--transparent-pages .reader-body:not(.reader-body--paged),
.reader-page--text-shadow.reader-page--transparent-pages .reader-page-sheet:not(.reader-page-sheet--measure) .reader-html {
    text-shadow: 0 1px 2px color-mix(in srgb, var(--reader-bg) 36%, transparent);
}

.reader-page--transparent-status .reader-mobile-footer,
.reader-page--transparent-status .reader-desktop-footer {
    background: transparent !important;
    box-shadow: none;
}

.reader-page--transparent-status .reader-status-bar {
    border-color: color-mix(in srgb, var(--reader-border) 48%, transparent) !important;
    background: transparent !important;
    box-shadow: none !important;
    color: var(--reader-text);
}

.reader-page--text-shadow.reader-page--transparent-status .reader-status-bar {
    text-shadow: 0 1px 2px color-mix(in srgb, var(--reader-bg) 42%, transparent);
}

.reader-page:not(.reader-page--text-shadow) .reader-body,
.reader-page:not(.reader-page--text-shadow) .reader-page-sheet .reader-html,
.reader-page:not(.reader-page--text-shadow) .reader-status-bar {
    text-shadow: none !important;
}

.reader-theme-eink .reader-page-slide-x-forward-enter-active,
.reader-theme-eink .reader-page-slide-x-forward-leave-active,
.reader-theme-eink .reader-page-slide-x-back-enter-active,
.reader-theme-eink .reader-page-slide-x-back-leave-active,
.reader-theme-eink .reader-page-slide-y-forward-enter-active,
.reader-theme-eink .reader-page-slide-y-forward-leave-active,
.reader-theme-eink .reader-page-slide-y-back-enter-active,
.reader-theme-eink .reader-page-slide-y-back-leave-active {
    transition: none;
    will-change: auto;
}

@media (max-width: 1023.98px) {
    .reader-back-btn--note-return {
        min-width: 42px;
        min-height: 42px;
    }

    .reader-back-btn--note-return :deep(.block) {
        display: none;
    }
}

@media (max-width: 900px) {
    .reader-toolbar {
        flex-direction: column;
        align-items: stretch;
    }

    .reader-toolbar-actions {
        left: 10px;
        right: 10px;
        width: auto;
        justify-content: flex-start;
    }

    .reader-controls-header {
        flex-direction: column;
        align-items: stretch;
    }

    .reader-controls-state {
        justify-content: space-between;
        width: 100%;
    }

    .reader-progress-text {
        text-align: left;
    }
}

@media (max-width: 640px) {
    .reader-toolbar {
        padding: 8px 8px 10px;
        gap: 8px;
        z-index: 40;
        backdrop-filter: none;
    }

    .reader-toolbar-main {
        display: flex;
        align-items: center;
        gap: 8px;
    }

    .reader-back-btn {
        min-width: 42px;
        min-height: 42px;
    }

    .reader-back-btn :deep(.block) {
        display: none;
    }

    .reader-book-meta {
        flex: 1 1 auto;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }

    .reader-book-title {
        font-size: 13px;
        line-height: 1.12;
        display: -webkit-box;
        -webkit-line-clamp: 2;
        -webkit-box-orient: vertical;
        white-space: normal;
        overflow: hidden;
    }

    .reader-book-title.is-expanded {
        -webkit-line-clamp: initial;
        overflow: visible;
    }

    .reader-book-author {
        margin-top: 0;
        font-size: 12px;
        line-height: 1.2;
        display: -webkit-box;
        -webkit-line-clamp: 1;
        -webkit-box-orient: vertical;
        white-space: normal;
        overflow: hidden;
    }

    .reader-book-author.is-expanded {
        -webkit-line-clamp: initial;
        overflow: visible;
    }

    .reader-book-progress {
        margin-top: 2px;
        font-size: 11px;
        line-height: 1.2;
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
    }

    .reader-toolbar-quick-actions {
        display: none;
    }

    .reader-profile-chip {
        flex: 0 0 auto;
        max-width: 94px;
        min-height: 32px;
        padding: 5px 8px;
        gap: 5px;
        font-size: 11px;
        border-radius: 12px;
    }

    .reader-profile-chip :deep(.q-icon) {
        font-size: 16px;
    }

    .reader-profile-chip span {
        max-width: 58px;
    }

    .reader-home {
        padding: 16px 10px 22px;
    }

    .reader-home-head,
    .reader-home-book {
        grid-template-columns: 1fr;
        display: grid;
    }

    .reader-home-actions,
    .reader-home-book-actions {
        align-items: stretch;
    }

    .reader-home-tabs {
        flex-wrap: wrap;
        align-items: stretch;
    }

    .reader-home-tab-list,
    .reader-home-tab-actions {
        flex: 1 1 100%;
    }

    .reader-home-tab-actions {
        justify-content: flex-end;
    }

    .reader-home-reset-btn {
        flex: 1 1 auto;
    }

    .reader-home-search-row {
        grid-template-columns: 1fr;
    }

    .reader-home-actions .q-btn,
    .reader-home-book-actions .q-btn {
        flex: 1 1 150px;
    }

    .reader-home-theme :deep(.q-btn) {
        flex: 0 0 auto;
    }

    .reader-icon-btn {
        width: 34px;
        height: 34px;
    }

    .reader-toolbar-actions {
        position: fixed;
        left: 4px;
        right: 4px;
        top: auto;
        bottom: calc(env(safe-area-inset-bottom, 0px) + 8px);
        z-index: 70;
        align-items: stretch;
        flex-direction: column;
        justify-content: flex-start;
        gap: 8px;
        width: auto;
        max-height: min(44vh, 372px);
        max-height: min(44dvh, 372px);
        margin: 0;
        padding: 18px 10px 10px;
        overflow-x: hidden;
        overflow-y: auto;
        overscroll-behavior: contain;
        contain: none;
        border: 1px solid var(--reader-border);
        border-radius: 20px 20px 16px 16px;
        background: color-mix(in srgb, var(--reader-surface) 96%, var(--reader-bg) 4%);
        box-shadow: 0 -14px 44px rgba(0, 0, 0, 0.28);
        backdrop-filter: blur(14px);
    }

    .reader-toolbar-actions::before {
        content: "";
        position: absolute;
        top: 7px;
        left: 50%;
        width: 42px;
        height: 4px;
        border-radius: 999px;
        background: color-mix(in srgb, var(--reader-muted) 44%, transparent);
        transform: translateX(-50%);
    }

    .reader-mobile-footer--settings {
        flex: 0 0 var(--reader-mobile-settings-height, min(46dvh, 388px));
        height: var(--reader-mobile-settings-height, min(46dvh, 388px));
        min-height: 0;
        gap: 0;
        padding: 0;
        border: 0;
        background: transparent;
        box-shadow: none;
        pointer-events: none;
    }

    .reader-controls-body {
        grid-template-columns: 1fr;
        gap: 8px;
    }

    .reader-controls-group {
        padding: 9px;
        border-radius: 14px;
    }

    .reader-spacing-grid {
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: 5px;
    }

    .reader-spacing-grid .reader-control-label {
        min-height: 22px;
        line-height: 1.12;
        font-size: 10px;
    }

    .reader-spacing-grid .reader-stepper {
        min-height: 32px;
        border-radius: 12px;
    }

    .reader-spacing-grid .reader-stepper :deep(.q-btn) {
        min-height: 30px;
        min-width: 28px;
        padding: 0;
    }

    .reader-spacing-grid .reader-stepper-value {
        min-width: 34px;
        font-size: 11px;
    }

    .reader-mobile-spacing-control {
        display: flex;
        flex-direction: column;
        gap: 6px;
        min-width: 0;
    }

    .reader-mobile-spacing-stepper {
        display: grid;
        grid-template-columns: minmax(86px, 1fr) minmax(0, 1.4fr);
        align-items: center;
        gap: 8px;
    }

    .reader-mobile-spacing-active {
        min-width: 0;
        color: var(--reader-text);
        font-size: 12px;
        font-weight: 800;
        line-height: 1.1;
    }

    .reader-mobile-spacing-targets {
        display: flex;
        gap: 5px;
        min-width: 0;
        overflow-x: auto;
        overscroll-behavior-x: contain;
        scrollbar-width: none;
    }

    .reader-mobile-spacing-targets::-webkit-scrollbar {
        display: none;
    }

    .reader-mobile-spacing-target {
        flex: 0 0 auto;
        display: inline-flex;
        align-items: center;
        gap: 6px;
        min-height: 32px;
        padding: 5px 9px;
        border: 1px solid var(--reader-border);
        border-radius: 999px;
        background: var(--reader-surface-2);
        color: var(--reader-muted);
        font: inherit;
        font-size: 11px;
        font-weight: 800;
        line-height: 1;
    }

    .reader-mobile-spacing-target strong {
        color: var(--reader-text);
        font-weight: 850;
    }

    .reader-mobile-spacing-target.is-active {
        border-color: color-mix(in srgb, var(--reader-accent) 42%, var(--reader-border));
        background: var(--reader-accent-soft);
        color: var(--reader-accent);
    }

    .reader-mobile-spacing-target.is-active strong {
        color: var(--reader-accent);
    }

    .reader-theme-switch,
    .reader-stepper,
    .reader-font-select,
    .reader-background-control {
        width: 100%;
        max-width: none;
        justify-content: center;
        border-radius: 14px;
        min-height: 44px;
    }

    .reader-controls-tabs {
        min-height: 38px;
        flex-wrap: nowrap;
    }

    .reader-controls-tabs :deep(.q-btn),
    .reader-theme-switch :deep(.q-btn),
    .reader-stepper :deep(.q-btn) {
        min-height: 36px;
    }

    .reader-reset-control :deep(.q-btn) {
        min-height: 44px;
    }

    .reader-search-toolbar :deep(.q-btn) {
        min-height: 44px;
    }

    .reader-font-select :deep(.q-field__control) {
        min-height: 44px;
        height: 44px;
    }

    .reader-progress-text {
        width: 100%;
        min-width: 0;
        text-align: left;
        padding-left: 4px;
        white-space: normal;
    }

    .reader-shell {
        padding: 2px 2px 10px;
    }

    .reader-shell--paged {
        padding:
            var(--reader-page-outer-gap-top, 10px)
            var(--reader-page-outer-gap-right, 6px)
            var(--reader-page-outer-gap-bottom, 10px)
            var(--reader-page-outer-gap-left, 6px);
    }

    .reader-body--paged {
        width: 100%;
        border-radius: 20px;
        box-shadow: 0 12px 28px rgba(0, 0, 0, 0.12);
    }

    .reader-pages {
        margin-bottom: 12px;
    }

    .reader-page-sheet,
    .reader-page-sheet--horizontal {
        width: 100%;
        max-width: 100%;
        border-radius: 16px;
    }

    .reader-shell--paged-horizontal {
        padding-inline: 0;
    }

    .reader-cover,
    .reader-html :deep(.reader-cover),
    .reader-body--paged .reader-cover,
    .reader-body--paged .reader-html :deep(.reader-cover) {
        width: 140px;
        max-width: 46vw;
    }

    .reader-debug-panel {
        top: calc(env(safe-area-inset-top, 0px) + 82px);
        right: 8px;
        bottom: auto;
        max-height: min(48dvh, 360px);
        overflow-y: auto;
    }

    .reader-body {
        width: 100%;
    }

    .reader-mobile-bar {
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
    }

    /* Reserve room for whole words before distributing the remaining space. */
    .reader-mobile-bar--with-contents,
    .reader-mobile-bar--tts {
        grid-template-columns: repeat(4, minmax(min-content, 1fr));
    }

    .reader-mobile-bar--tts.reader-mobile-bar--with-contents {
        grid-template-columns: repeat(5, minmax(min-content, 1fr));
        gap: clamp(2px, 5vw - 14px, 6px);
    }

    .reader-mobile-bar--tts.reader-mobile-bar--with-contents .reader-mobile-btn {
        padding-inline: clamp(1px, 4vw - 12px, 4px);
    }

    .reader-mobile-btn {
        min-height: 60px;
        border-radius: 15px;
    }

    .reader-mobile-btn :deep(.q-icon) {
        font-size: 18px;
    }

    .reader-mobile-btn :deep(.block),
    .reader-mobile-btn-label {
        font-size: 10px;
    }
}
</style>
