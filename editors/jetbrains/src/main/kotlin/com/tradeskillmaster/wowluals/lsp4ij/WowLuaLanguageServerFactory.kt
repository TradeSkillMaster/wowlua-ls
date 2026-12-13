package com.tradeskillmaster.wowluals.lsp4ij

import com.intellij.codeInsight.lookup.LookupElement
import com.intellij.openapi.editor.DefaultLanguageHighlighterColors
import com.intellij.openapi.editor.colors.TextAttributesKey
import com.intellij.openapi.project.Project
import com.intellij.psi.PsiFile
import com.redhat.devtools.lsp4ij.LanguageServerEnablementSupport
import com.redhat.devtools.lsp4ij.LanguageServerFactory
import com.redhat.devtools.lsp4ij.LanguageServersRegistry
import com.redhat.devtools.lsp4ij.client.features.LSPClientFeatures
import com.redhat.devtools.lsp4ij.client.features.LSPCompletionFeature
import com.redhat.devtools.lsp4ij.client.features.LSPSelectionRangeFeature
import com.redhat.devtools.lsp4ij.client.features.LSPSemanticTokensFeature
import com.redhat.devtools.lsp4ij.server.CannotStartProcessException
import com.redhat.devtools.lsp4ij.server.ProcessStreamConnectionProvider
import com.redhat.devtools.lsp4ij.server.StreamConnectionProvider
import com.tradeskillmaster.wowluals.WowLuaServerPath
import com.tradeskillmaster.wowluals.WowLuaSettings
import com.tradeskillmaster.wowluals.WowLuaStubDir
import org.eclipse.lsp4j.CompletionItem
import org.eclipse.lsp4j.services.LanguageServer

/**
 * The plugin's LSP client. LSP4IJ is a required dependency, so this is the sole
 * backend on every IDE — it serves files outside the project content (e.g.
 * go-to-definition targets inside WoW API stubs) and scopes servers strictly
 * per project.
 */
class WowLuaLanguageServerFactory : LanguageServerFactory, LanguageServerEnablementSupport {

    override fun createConnectionProvider(project: Project): StreamConnectionProvider {
        // Direct the server to materialize go-to-definition stub files into a
        // directory we watch and load into the VFS (see WowLuaStubDir): otherwise
        // LSP4IJ can't resolve the out-of-project target and go-to-definition on a
        // stub falls back to "find usages".
        WowLuaStubDir.ensureWatched()
        val env = mapOf(WowLuaStubDir.ENV_VAR to WowLuaStubDir.path().toString())
        val server = WowLuaServerPath.resolve()
        return object : ProcessStreamConnectionProvider(
            listOf((server as? WowLuaServerPath.Resolution.Found)?.path ?: "wowlua_ls"),
            project.basePath ?: ".",
            env,
        ) {
            // LSP4IJ shows a start failure's message in its "Cannot start server"
            // notification, so say why there's no server to run and what to do,
            // rather than let the process launch fail with a bare "No such file".
            override fun start() {
                if (server is WowLuaServerPath.Resolution.Problem) throw CannotStartProcessException(server.message)
                super.start()
            }
        }
    }

    // Adds the server's own requests (`wowlua/typeHover`) to the proxy LSP4IJ
    // hands out as `LanguageServerItem.server`.
    override fun getServerInterface(): Class<out LanguageServer> = WowLuaLanguageServerApi::class.java

    override fun createClientFeatures(): LSPClientFeatures =
        LSPClientFeatures().setSelectionRangeFeature(object : LSPSelectionRangeFeature() {
            // Advertising `selectionRange` makes LSP4IJ switch IntelliJ's own word
            // selectioner off for every file it maps to us, so double-click/Ctrl-W
            // then selects whatever we answer. Its check for that skips the
            // `isFileSupported` guard its own selection handler applies, so an
            // in-memory file whose *name* matches our patterns loses word selection
            // with nothing to replace it. Concretely: IntelliJ 2026.2 injects a
            // ```lua markdown fence as a TextMate fragment named `<host>.lua`
            // (`TextMateFallbackLanguageProvider` + the extension-aware
            // `startInjecting`), and a double-click in a README fence selected the
            // whole block. Apply the same guard here.
            override fun isSelectionRangeSupported(file: PsiFile): Boolean =
                LanguageServersRegistry.getInstance().isFileSupported(file) &&
                    super.isSelectionRangeSupported(file)
        }).setSemanticTokensFeature(object : LSPSemanticTokensFeature() {
            // The server emits the non-standard `builtinConstant` token type for
            // boolean / nil literals inside `expression<>` strings; map it to the
            // IDE's constant color (IntelliJ only maps the standard LSP token types).
            override fun getTextAttributesKey(
                tokenType: String,
                tokenModifiers: List<String>,
                file: PsiFile,
            ): TextAttributesKey? =
                if (tokenType == "builtinConstant") DefaultLanguageHighlighterColors.CONSTANT
                else super.getTextAttributesKey(tokenType, tokenModifiers, file)
        }).setCompletionFeature(object : LSPCompletionFeature() {
            // Marks our items for WowLuaMultiCaretCompletionContributor, which makes
            // accepting one complete at every caret, not just the primary one.
            override fun createLookupElement(item: CompletionItem, context: LSPCompletionContext): LookupElement? =
                super.createLookupElement(item, context)?.also { it.putUserData(MultiCaretCompletion.SERVER_ITEM, true) }
        }).setHoverFeature(WowLuaHoverFeature())

    // LSP4IJ's "Language Servers" UI drives these, letting the user turn the
    // server off without uninstalling the plugin. Persisted in WowLuaSettings so
    // the choice survives restarts (the LSP4IJ base class only tracks it in memory).
    override fun isEnabled(project: Project): Boolean =
        !WowLuaSettings.getInstance().lsp4ijServerDisabled

    override fun setEnabled(enabled: Boolean, project: Project) {
        WowLuaSettings.getInstance().lsp4ijServerDisabled = !enabled
    }
}
