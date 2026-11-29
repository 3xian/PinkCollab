package dev.pinkcollab.ui

import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshDefaults
import androidx.compose.material3.pulltorefresh.pullToRefresh
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.style.TextOverflow
import dev.pinkcollab.data.*
import dev.pinkcollab.ui.theme.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

@Composable
@OptIn(ExperimentalMaterial3Api::class)
internal fun SessionPage(
    state: SessionPageState,
    onAction: (SessionAction) -> Unit,
    onApplyModelSettings: suspend (ModelSettingsChanges) -> Unit,
    isActive: Boolean = true,
    contentTopInset: Dp = 0.dp,
    loadToolDetails: suspend (String, String?) -> ToolDetailPage = { _, _ -> error("Tool details unavailable") },
    topScrim: @Composable () -> Unit = {},
    recoveryAction: RecoveryPrimaryAction? = null,
) {
    val load = state.detail
    val host = state.host.takeIf { load is LoadState.Ready && load.value.snapshotToken != null }
    val draft = state.draft
    val selectingFiles = state.selectingFiles
    val activity = state.activity
    val modelState = state.model
    val onPrompt: () -> Unit = { onAction(SessionAction.Send) }
    val onDraftTextChange: (String) -> Unit = { onAction(SessionAction.DraftChanged(it)) }
    val onFileSelected: (Uri) -> Unit = { onAction(SessionAction.FileSelected(it)) }
    val onFileRemoved: (String) -> Unit = { onAction(SessionAction.FileRemoved(it)) }
    val onCommand: (SessionUserCommand) -> Unit = { onAction(SessionAction.Command(it)) }
    val onRespond: (AttentionResponse) -> Unit = { onAction(SessionAction.Respond(it)) }
    val onLoadModels: (Boolean) -> Unit = { onAction(SessionAction.LoadModels(it)) }
    // Keep the composer mounted while the selected session's details arrive.
    // The summary supplies identity only; it does not enable runtime actions.
    val detail = (load as? LoadState.Ready)?.value ?: SessionDetail(
        session = requireNotNull(state.summary),
        savedHistory = SavedHistory.Loading,
    )
    val context = LocalContext.current
    val renderer = remember(context, detail.session.hostId, detail.session.id) {
        SessionMarkdownRenderer(createSessionMarkwon(context))
    }
    val session = detail.session
    val currentDetailLoader by rememberUpdatedState(loadToolDetails)
    val toolDetails = remember(session.hostId, session.id, session.generation) {
        ToolDetailsController { callId, cursor -> currentDetailLoader(callId, cursor) }
    }
    val prompt = draft.text
    val selectedFiles = draft.files
    var fileError by remember(session.id) { mutableStateOf<String?>(null) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        fileError = null
        var count = selectedFiles.size
        val seen = selectedFiles.map { it.uri }.toMutableSet()
        for (uri in uris) {
            if (!seen.add(uri.toString())) continue
            if (count >= 5) {
                fileError = "Up to 5 files per message"
                break
            }
            count++
            onFileSelected(uri)
        }
    }
    var showModels by rememberSaveable(session.hostId, session.id) { mutableStateOf(false) }
    val settingsScope = key(session.hostId, session.id) { rememberCoroutineScope() }
    var fastJob by remember(session.hostId, session.id) { mutableStateOf<Job?>(null) }
    var fastError by remember(session.hostId, session.id) { mutableStateOf<String?>(null) }
    var showQuickInputs by rememberSaveable(session.hostId, session.id) { mutableStateOf(false) }
    var showExitConfirmation by rememberSaveable(session.id) { mutableStateOf(false) }
    val controls = sessionControls(detail, host, draft, selectingFiles, activity)
    val attached = controls.attached
    val savedHistory = detail.savedHistory
    val historyItems = state.historyItems ?: savedHistory.items
    val liveItems = if (session.runtimeAttached) detail.liveItems else emptyList()
    val conversation = remember(historyItems, liveItems) { conversationTimeline(historyItems, liveItems) }
    val conversationDisplay = remember(conversation) { projectSessionTimeline(conversation) }
    // A reply closes every earlier disclosure, including groups opened during prior work phases.
    // Keep the key stable through text deltas and later tool calls so reading history stays possible.
    val activityCollapseKey = conversationDisplay.lastOrNull {
        it is SessionDisplayItem.Message && it.role == "assistant"
    }?.id.let { replyId -> if (detail.streaming.isNotBlank()) "streaming:$replyId" else replyId }
    val liveOperationIds = remember(liveItems) {
        liveItems.drop(liveItems.indexOfLast { it.kind == "user" } + 1)
            .mapNotNull { it.tool?.callId }.toSet()
    }
    val working = isActive && host?.connected == true && session.status == SessionStatus.Running &&
        session.runtimeAttached && detail.streaming.isBlank() && session.attention == null
    val activeGroupId = (conversationDisplay.lastOrNull() as? SessionDisplayItem.ActivityGroup)
        ?.takeIf { working && it.operations.any { operation -> operation.callId in liveOperationIds } }?.id
    val savedTodo = remember(historyItems) { projectSessionTodo(historyItems) }
    val liveTodo = remember(liveItems) { projectSessionTodo(liveItems) }
    val todo = latestSessionTodo(savedTodo, liveTodo)
    var todoExpanded by rememberSaveable(session.hostId, session.id) { mutableStateOf(false) }
    LaunchedEffect(todo == null) { if (todo == null) todoExpanded = false }
    BackHandler(todoExpanded && isActive) { todoExpanded = false }
    val historyError = sessionHistoryError(detail, state.host, state.refreshError)
    val awaitingHistory = historyError == null &&
        (savedHistory == SavedHistory.Loading || savedHistory == SavedHistory.Failed) && conversationDisplay.isEmpty() &&
        detail.streaming.isBlank() && session.attention == null
    val contentReady = load is LoadState.Ready && !awaitingHistory
    // Retained content starts visible; refreshes never reset a completed entrance.
    val contentOpacity = remember(session.hostId, session.id) {
        Animatable(if (contentReady) 1f else 0f)
    }
    LaunchedEffect(contentReady, contentOpacity) {
        if (contentReady && contentOpacity.value < 1f) contentOpacity.animateTo(1f, tween(300))
    }
    // Loading is presentation only; subscription readiness still gates runtime actions.
    val workStatus = when {
        load == LoadState.Loading -> SessionWorkStatus(WorkStatusKind.Loading, "Loading conversation")
        load !is LoadState.Ready -> null
        detail.snapshotToken == null && state.host?.connected == true ->
            SessionWorkStatus(WorkStatusKind.Loading, "Loading conversation")
        else -> {
            val current = remember(session, detail.liveItems, detail.streaming.isNotBlank(),
                state.host?.connection, state.sendProgress) {
                sessionWorkStatus(detail, state.host, state.sendProgress)
            }
            if (awaitingHistory && (current.kind == WorkStatusKind.Ready || current.kind == WorkStatusKind.OnHost)) {
                SessionWorkStatus(WorkStatusKind.Loading, "Loading conversation")
            } else current
        }
    }
    val timelineState = rememberLazyListState(initialFirstVisibleItemIndex = Int.MAX_VALUE)
    val historyPullState = rememberPullToRefreshState()
    var followTimeline by rememberSaveable(session.id) { mutableStateOf(true) }
    val canLoadEarlier = isActive && savedHistory.nextCursor != null &&
        host?.connected == true && !activity.history
    val onLoadEarlier: () -> Boolean = {
        if (canLoadEarlier) {
            followTimeline = false
            onAction(SessionAction.LoadEarlierHistory)
            true
        } else false
    }
    LaunchedEffect(isActive) {
        if (isActive) followTimeline = true
    }

    val inputEnabled = controls.inputEnabled
    val commandSession = state.summary ?: session
    val commandQuery = slashCommandQuery(prompt)
    val settingsSynced = host?.connected == true && session.runtimeAttached == commandSession.runtimeAttached &&
        session.generation == commandSession.generation
    val canChooseModel = settingsSynced && controls.canChooseModel && fastJob?.isActive != true
    val currentModel = detail.model.takeIf { settingsSynced && attached }
    val commandsAvailable = attached && commandSession.runtimeAttached
    val commandState = currentCommands(state.commands, commandSession.generation)
    LaunchedEffect(isActive, commandQuery != null, commandsAvailable, commandSession.generation) {
        if (isActive && commandQuery != null && commandsAvailable) {
            onAction(SessionAction.LoadCommands())
        }
    }
    var composerHeightPx by remember(session.id) { mutableIntStateOf(0) }
    val timelineScrollIntent = remember(timelineState) {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source == NestedScrollSource.UserInput && available.y > 0f && timelineState.canScrollBackward) {
                    followTimeline = false
                }
                return Offset.Zero
            }

            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                // Layout changes can temporarily fit the viewport; only scrolling
                // forward to the end resumes following after manual inspection.
                if (consumed.y < 0f && !timelineState.canScrollForward) followTimeline = true
                return Offset.Zero
            }
        }
    }
    // Markdown finishes rendering after its source update. Follow measured layout,
    // including reply growth and tool transitions, rather than racing the next frame.
    LaunchedEffect(isActive, followTimeline) {
        if (!isActive || !followTimeline) return@LaunchedEffect
        snapshotFlow {
            if (timelineState.isScrollInProgress) null else timelineState.layoutInfo
        }.collect { layout ->
            if (layout != null && timelineState.canScrollForward) {
                val last = layout.totalItemsCount - 1
                if (last >= 0) timelineState.scrollToItem(last)
            }
        }
    }
    val density = LocalDensity.current
    val composerClearance = with(density) { composerHeightPx.toDp() } + 12.dp
    val imeInsets = WindowInsets.ime
    val navigationInsets = WindowInsets.navigationBars
    // IME insets animate every frame. Moving the composer during placement keeps that
    // animation from remeasuring its text field, buttons, and attachment chips.
    val keyboardOffset = Modifier.offset {
        val overlap = (imeInsets.getBottom(this) - navigationInsets.getBottom(this))
            .coerceAtLeast(0)
        IntOffset(0, -overlap)
    }
    val composerShape = RoundedCornerShape(14.dp)
    fun Modifier.composerCard() = this
        .shadow(
            elevation = 6.dp,
            shape = composerShape,
            clip = false,
            ambientColor = Color.Black.copy(alpha = 0.10f),
            spotColor = Color.Black.copy(alpha = 0.08f),
        )
        .clip(composerShape)
        .background(Base1)
    val placeholder = remember(conversation) {
        conversation.lastOrNull { it.kind == "user" }?.text ?: "What should OMP do?"
    }

    BoxWithConstraints(Modifier.fillMaxSize()) {
        val todoHeaderHeight = todoPanelHeaderHeight()
        val todoClearance = if (todo != null) todoHeaderHeight + 12.dp else 0.dp
        val keyboardHeight = with(density) {
            (imeInsets.getBottom(this) - navigationInsets.getBottom(this)).coerceAtLeast(0).toDp()
        }
        val todoOverlayTop = contentTopInset + 6.dp
        val panelMaxHeight = (maxHeight - todoOverlayTop - composerClearance - keyboardHeight - 6.dp)
            .coerceAtLeast(todoHeaderHeight)
        if (load is LoadState.Ready) MaterialTheme(
            colorScheme = MaterialTheme.colorScheme,
            typography = SessionTypography,
        ) {
            Box(Modifier.fillMaxSize().graphicsLayer { alpha = contentOpacity.value }
                .pullToRefresh(
                state = historyPullState,
                isRefreshing = activity.history,
                enabled = canLoadEarlier,
                onRefresh = { onLoadEarlier() },
            )) {
                LazyColumn(
                    Modifier.fillMaxSize().nestedScroll(timelineScrollIntent).testTag("sessionTimeline").semantics {
                        if (canLoadEarlier) {
                            customActions = listOf(CustomAccessibilityAction("Load earlier messages", onLoadEarlier))
                        }
                    },
                    state = timelineState,
                    contentPadding = PaddingValues(
                        top = contentTopInset + todoClearance + 8.dp,
                        // Keeps the last timeline item clear of the floating composer card.
                        bottom = composerClearance,
                    ),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    items(conversationDisplay, key = { it.id }, contentType = { it::class }) { item ->
                        Box(Modifier.animateItem(fadeInSpec = tween(220), placementSpec = null)) {
                            DisplayItem(item, renderer, liveActivity = item.id == activeGroupId,
                                toolDetails = toolDetails, liveOperationIds = liveOperationIds,
                                onInspectActivity = { followTimeline = false }, collapseKey = activityCollapseKey)
                        }
                    }
                    if (working && activeGroupId == null) item(key = "timeline-working") {
                        TimelineWorkingIndicator()
                    }
                    if (session.runtimeAttached && detail.streaming.isNotBlank()) item(key = "streaming") {
                        Column(
                            Modifier.messageSurface(),
                        ) {
                            detail.model?.let { model ->
                                ReplyModelLabel(model)
                                Spacer(Modifier.height(6.dp))
                            }
                            TimelineMessageBody(detail.streaming) { _ ->
                                Text(detail.streaming, style = MaterialTheme.typography.bodySmall, color = TextHigh)
                            }
                        }
                    }
                    detail.operations.lastOrNull()?.let { receipt ->
                        operationStatusText(receipt)?.let { text ->
                            item(key = "operation-${receipt.commandId}") {
                                Surface(
                                    modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp),
                                    shape = RoundedCornerShape(12.dp),
                                    color = MaterialTheme.colorScheme.errorContainer,
                                    contentColor = MaterialTheme.colorScheme.onErrorContainer,
                                ) {
                                    Text(text, modifier = Modifier.padding(12.dp), style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }
                    }
                    session.attention?.let { attention ->
                        item(key = "attention") {
                            key(session.hostId, session.id, session.generation) {
                                AttentionCard(attention, !activity.inputBusy && attached, onRespond)
                            }
                        }
                    }
                    if (historyError != null) item(key = "history-failed") {
                        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 16.dp)) {
                            Text(historyError, color = TextMid,
                                style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    // A separate end anchor reaches the bottom even when the final message is taller than the viewport.
                    item(key = "timeline-end") { Spacer(Modifier.fillMaxWidth().height(1.dp).testTag("timelineEnd")) }
                }
                if (savedHistory.nextCursor != null || activity.history) {
                    PullToRefreshDefaults.Indicator(
                        state = historyPullState,
                        isRefreshing = activity.history,
                        modifier = Modifier.align(Alignment.TopCenter)
                            .offset(y = contentTopInset + todoClearance).testTag("historyPullIndicator"),
                        color = BrandPink,
                    )
                }
            }
        }
        if (load is LoadState.Failed) {
            EmptyState("Could not load this session", load.message,
                modifier = Modifier.padding(top = contentTopInset, bottom = composerClearance))
        } else if (load == LoadState.Loading || awaitingHistory) {
            TimelineLoadingState(Modifier.padding(top = contentTopInset, bottom = composerClearance)
                .testTag(if (load == LoadState.Loading) "sessionLoading" else "historyLoading"))
        }
        // Keep the card-strip scrim above scrolling content but below the composer and TODO panel.
        topScrim()
        Box(
            Modifier
                .align(Alignment.BottomCenter)
                .then(keyboardOffset)
                .fillMaxWidth()
                .height(composerClearance + 32.dp)
                .background(
                    Brush.verticalGradient(
                        0.00f to Base0.copy(alpha = 0f),
                        // Keep scrolled messages clear of the controls on a paper backdrop.
                        (32.dp / (composerClearance + 32.dp)) to Base0.copy(alpha = 0.94f),
                        1.00f to Base0,
                    ),
                ),
        )
        Column(
            Modifier
                .align(Alignment.BottomCenter)
                .then(keyboardOffset)
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 6.dp)
                .onSizeChanged { composerHeightPx = it.height },
        ) {
            workStatus?.let { SessionWorkStatusLine(it, recoveryAction = recoveryAction) }
            if (isActive && commandQuery != null) {
                SlashCommandSuggestions(
                    state = commandState,
                    query = commandQuery,
                    available = commandsAvailable,
                    enabled = inputEnabled,
                    retry = { onAction(SessionAction.LoadCommands(force = true)) },
                    select = onDraftTextChange,
                    modifier = Modifier.padding(bottom = 6.dp),
                )
            }
            Row(
                Modifier.fillMaxWidth().height(IntrinsicSize.Min),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Column(
                    Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .composerCard()
                        .testTag("sessionComposer"),
                    verticalArrangement = Arrangement.SpaceBetween,
                ) {
                    val composerTextStyle = MaterialTheme.typography.bodyLarge.copy(
                        fontSize = 13.sp,
                        lineHeight = 18.sp,
                        platformStyle = PlatformTextStyle(includeFontPadding = false),
                    )
                    Row(
                        Modifier.fillMaxWidth().padding(start = ComposerContentInset),
                        verticalAlignment = Alignment.Top,
                    ) {
                        BasicTextField(
                            value = prompt,
                            onValueChange = onDraftTextChange,
                            modifier = Modifier
                                .testTag("sessionInput")
                                .weight(1f)
                                .heightIn(min = 48.dp, max = 180.dp)
                                // Center the first 18sp line beside the attachment target.
                                .padding(top = 15.dp)
                                .onFocusChanged {
                                    if (it.isFocused) todoExpanded = false
                                },
                            enabled = inputEnabled,
                            textStyle = composerTextStyle.copy(
                                color = if (inputEnabled) TextHigh else Gray400.copy(alpha = 0.65f),
                            ),
                            cursorBrush = SolidColor(Purple400),
                            maxLines = 5,
                            decorationBox = { innerTextField ->
                                Box(Modifier.fillMaxWidth()) {
                                    if (prompt.isEmpty()) {
                                        Text(
                                            placeholder,
                                            style = composerTextStyle,
                                            color = Gray400.copy(alpha = if (inputEnabled) 0.82f else 0.48f),
                                            maxLines = 1,
                                            softWrap = false,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    innerTextField()
                                }
                            },
                        )
                        IconButton(
                            onClick = rememberHapticOnClick { picker.launch(arrayOf("*/*")) },
                            enabled = controls.canAttach,
                            modifier = Modifier.size(48.dp),
                        ) {
                            Icon(
                                Icons.Outlined.AttachFile,
                                contentDescription = "Attach files",
                                modifier = Modifier.size(20.dp),
                                tint = if (controls.canAttach) TextMid else Gray400.copy(alpha = 0.34f),
                            )
                        }
                    }
                    if (selectedFiles.isNotEmpty()) {
                        Row(
                            Modifier
                                .fillMaxWidth()
                                .padding(start = ComposerContentInset)
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            selectedFiles.forEach { file ->
                                InputChip(
                                    selected = true,
                                    enabled = inputEnabled,
                                    onClick = { onFileRemoved(file.id) },
                                    label = { Text(file.name, maxLines = 1) },
                                    trailingIcon = { Icon(Icons.Outlined.Close, contentDescription = "Remove ${file.name}", modifier = Modifier.size(14.dp)) },
                                )
                            }
                        }
                    }
                    fileError?.let {
                        Text(
                            it,
                            modifier = Modifier.padding(horizontal = ComposerContentInset),
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                    fastError?.let { message ->
                        Text(message, modifier = Modifier.padding(horizontal = ComposerContentInset),
                            color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    }
                    ComposerSettingsBar(
                        model = currentModel,
                        canChooseModel = canChooseModel,
                        onChooseModel = { showModels = true },
                        onFastChange = { enabled ->
                            if (fastJob?.isActive != true) {
                                fastError = null
                                fastJob = settingsScope.launch {
                                    try {
                                        onApplyModelSettings(ModelSettingsChanges(null, null, enabled))
                                    } catch (e: CancellationException) {
                                        throw e
                                    } catch (e: Exception) {
                                        fastError = e.localizedMessage ?: "Could not change Fast mode."
                                    } finally {
                                        fastJob = null
                                    }
                                }
                            }
                        },
                        onQuickInputs = { showQuickInputs = true },
                    )
                }
                ComposerRail(
                    controls = controls,
                    onCommand = onCommand,
                    onExit = { showExitConfirmation = true },
                    onSend = { fileError = null; onPrompt() },
                    modifier = Modifier.align(Alignment.Bottom),
                )
            }
        }
        if (todo != null) {
            AnimatedVisibility(todoExpanded, modifier = Modifier.align(Alignment.TopCenter).offset(y = todoOverlayTop),
                enter = fadeIn(), exit = fadeOut()) {
                Box(Modifier.fillMaxWidth().height(panelMaxHeight).testTag("todoDismissArea")
                    .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null) {
                        todoExpanded = false
                    })
            }
            key(session.hostId, session.id) {
                FloatingTodoPanel(todo, live = host?.connected == true && session.status == SessionStatus.Running &&
                    liveTodo is SessionTodo.Snapshot,
                    expanded = todoExpanded, onExpandedChange = { todoExpanded = it },
                    maxHeight = panelMaxHeight.coerceAtMost((maxHeight - contentTopInset).coerceAtLeast(0.dp) * 0.65f),
                    modifier = Modifier.align(Alignment.TopCenter)
                        .padding(start = 12.dp, end = 12.dp, top = todoOverlayTop, bottom = 6.dp))
            }
        }
    }
    if (showModels) key(session.hostId, session.id) {
        LaunchedEffect(settingsSynced, attached, session.generation) {
            if (settingsSynced) onLoadModels(false)
        }
        ModelPickerSheet(
            state = modelState,
            usageState = state.usage,
            loadUsage = { onAction(SessionAction.LoadUsage) },
            current = currentModel,
            enabled = canChooseModel,
            dismiss = { showModels = false },
            refresh = { onLoadModels(true) },
            apply = onApplyModelSettings,
        )
    }
    if (showQuickInputs && isActive) {
        QuickInputsSheet(
            store = remember(context) { QuickInputStore(context) },
            currentDraft = prompt,
            canInsert = inputEnabled,
            onInsert = { text ->
                onDraftTextChange(if (prompt.isBlank()) text else "$prompt\n$text")
                showQuickInputs = false
            },
            dismiss = { showQuickInputs = false },
        )
    }
    if (showExitConfirmation) {
        ExitConfirmationDialog(
            dismiss = { showExitConfirmation = false },
            confirm = {
                showExitConfirmation = false
                onCommand(SessionUserCommand.Stop)
            },
        )
    }
}
