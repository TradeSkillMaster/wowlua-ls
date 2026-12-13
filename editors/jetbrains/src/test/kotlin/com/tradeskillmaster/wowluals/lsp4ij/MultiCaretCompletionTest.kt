package com.tradeskillmaster.wowluals.lsp4ij

import com.intellij.codeInsight.completion.CodeCompletionHandlerBase
import com.intellij.codeInsight.completion.CompletionContributor
import com.intellij.codeInsight.completion.CompletionContributorEP
import com.intellij.codeInsight.completion.CompletionParameters
import com.intellij.codeInsight.completion.CompletionResultSet
import com.intellij.codeInsight.completion.InsertionContext
import com.intellij.codeInsight.lookup.Lookup
import com.intellij.codeInsight.lookup.LookupElement
import com.intellij.ide.plugins.PluginManagerCore
import com.intellij.lang.Language
import com.intellij.openapi.command.WriteCommandAction
import com.intellij.openapi.command.undo.UndoManager
import com.intellij.openapi.extensions.LoadingOrder
import com.intellij.openapi.fileEditor.impl.text.TextEditorProvider
import com.intellij.testFramework.fixtures.BasePlatformTestCase
import com.tradeskillmaster.wowluals.WowLuaSettings

/**
 * Accepting a completion completes at every caret. LSP4IJ's items insert
 * themselves at the primary caret only (`DIRECT_INSERTION`); [FakeServerItem]
 * does the same, in IntelliJ's real completion, which the plugin's contributor
 * wraps as it wraps LSP4IJ's.
 */
class MultiCaretCompletionTest : BasePlatformTestCase() {
    override fun setUp() {
        super.setUp()
        // Keeps LSP4IJ's own contributor out: it would try to start our server,
        // and the fixture's completion is canceled while it waits on that.
        WowLuaSettings.getInstance().lsp4ijServerDisabled = true
        val core = PluginManagerCore.getPlugin(PluginManagerCore.CORE_ID)!!
        val ep = CompletionContributorEP("any", FakeServerContributor::class.java.name, core)
        val order = LoadingOrder.readOrder("first, after WowLuaMultiCaretCompletionContributor, before LSPCompletionContributor")
        CompletionContributor.EP.point.registerExtension(ep, order, testRootDisposable)
    }

    override fun tearDown() {
        try {
            WowLuaSettings.getInstance().lsp4ijServerDisabled = false
            FakeServerContributor.item = null
        } finally {
            super.tearDown()
        }
    }

    fun testCompletesAtEveryCaret() {
        complete("print(se<caret>)\nprint(se<caret>)\nprint(se<caret>)\n", FakeServerItem("self"))
        myFixture.checkResult("print(self<caret>)\nprint(self<caret>)\nprint(self<caret>)\n")
    }

    fun testCaretsBeforeAndAfterThePrimaryOne() {
        complete("se<caret> + se<caret> + se<caret>\nse<caret>\n", FakeServerItem("self"), primary = 1)
        myFixture.checkResult("self<caret> + self<caret> + self<caret>\nself<caret>\n")
    }

    fun testLeavesACaretWithOtherTextAlone() {
        complete("print(se<caret>)\nprint(xy<caret>)\nprint(use<caret>)\nprint(se<caret>)\n", FakeServerItem("self"))
        myFixture.checkResult("print(self<caret>)\nprint(xy<caret>)\nprint(use<caret>)\nprint(self<caret>)\n")
    }

    fun testMatchesTheWholeWordAfterTheCaretToo() {
        complete("se<caret>x\nse<caret>y\nse<caret>x\n", FakeServerItem("self"))
        myFixture.checkResult("self<caret>x\nse<caret>y\nself<caret>x\n")
    }

    fun testWithoutAPrefix() {
        complete("a.<caret>\nb.<caret>\nc.N<caret>\n", FakeServerItem("Name"), primary = 0)
        myFixture.checkResult("a.Name<caret>\nb.Name<caret>\nc.N<caret>\n")
    }

    fun testWithoutAPrefixOnlyAfterTheSameCharacter() {
        complete("a.<caret>\n<caret>\nfoo(<caret>)\nb.<caret>\n", FakeServerItem("Name"), primary = 0)
        myFixture.checkResult("a.Name<caret>\n<caret>\nfoo(<caret>)\nb.Name<caret>\n")
    }

    fun testLeavesACaretBeforeOtherTextAlone() {
        // The server leaves out a call's parentheses before a `(`, and closes a string
        // only where it isn't closed: a caret followed by something else is left alone.
        complete("fo<caret>\nfo<caret>(x)\nfo<caret>\n", FakeServerItem("foo()", caretBack = 1))
        myFixture.checkResult("foo(<caret>)\nfo<caret>(x)\nfoo(<caret>)\n")
        complete("x(\"OnE<caret>\ny(\"OnE<caret>\")\nz(\"OnE<caret>\n", FakeServerItem("OnEvent\"", caretBack = 1))
        myFixture.checkResult("x(\"OnEvent<caret>\"\ny(\"OnE<caret>\")\nz(\"OnEvent<caret>\"\n")
    }

    fun testMultiLineItemOnlyAtThePrimaryCaret() {
        // "Annotate function" writes the annotations of the function below the caret.
        complete(
            "---@<caret>\nfunction f(a) end\n---@<caret>\nfunction g(x) end\n",
            FakeServerItem("param x\n---@return number"),
        )
        myFixture.checkResult("---@<caret>\nfunction f(a) end\n---@param x\n---@return number<caret>\nfunction g(x) end\n")
    }

    fun testPutsEachCaretWhereThePrimaryOneEnds() {
        complete("fo<caret>\nfo<caret>\n", FakeServerItem("foo()", caretBack = 1))
        myFixture.checkResult("foo(<caret>)\nfoo(<caret>)\n")
    }

    fun testOneUndoRevertsEveryCaret() {
        complete("print(se<caret>)\nprint(se<caret>)\n", FakeServerItem("self"))
        myFixture.checkResult("print(self)\nprint(self)\n")
        UndoManager.getInstance(project).undo(TextEditorProvider.getInstance().getTextEditor(myFixture.editor))
        myFixture.checkResult("print(se)\nprint(se)\n")
    }

    fun testOneCaret() {
        complete("print(se<caret>)\nprint(se)\n", FakeServerItem("self"))
        myFixture.checkResult("print(self<caret>)\nprint(se)\n")
    }

    fun testRunsBeforeLsp4ijContributor() {
        val contributors = CompletionContributor.forLanguage(Language.ANY)
        val ours = contributors.indexOfFirst { it is WowLuaMultiCaretCompletionContributor }
        val lsp4ij = contributors.indexOfFirst {
            it.javaClass.name == "com.redhat.devtools.lsp4ij.features.completion.LSPCompletionContributor"
        }
        assertTrue("our contributor is registered", ours >= 0)
        assertTrue("LSP4IJ's contributor is registered", lsp4ij >= 0)
        assertTrue("ours ($ours) runs before LSP4IJ's ($lsp4ij)", ours < lsp4ij)
    }

    /** Completes [item] in [text], at the caret [primary] (the last by default). */
    private fun complete(text: String, item: FakeServerItem, primary: Int? = null) {
        myFixture.configureByText("addon.lua", text)
        if (primary != null) {
            val caretModel = myFixture.editor.caretModel
            val caret = caretModel.allCarets[primary]
            val position = caret.visualPosition
            caretModel.removeCaret(caret)
            caretModel.addCaret(position, true)
        }
        FakeServerContributor.item = item
        // Other contributors may offer words of the file too; choose ours then.
        val items = myFixture.completeBasic() ?: return
        myFixture.lookup.currentItem = items.first { it.getUserData(MultiCaretCompletion.SERVER_ITEM) == true }
        myFixture.finishLookup(Lookup.NORMAL_SELECT_CHAR)
    }

    /** Offers the test's item, as LSP4IJ's contributor offers the server's. */
    class FakeServerContributor : CompletionContributor() {
        override fun fillCompletionVariants(parameters: CompletionParameters, result: CompletionResultSet) {
            item?.let { result.addElement(it) }
        }

        companion object {
            var item: FakeServerItem? = null
        }
    }

    /**
     * Inserts [text] like LSP4IJ inserts a server item: itself
     * (`DIRECT_INSERTION`), over the word before the primary caret, with the
     * caret [caretBack] chars before its end.
     */
    class FakeServerItem(private val text: String, private val caretBack: Int = 0) : LookupElement() {
        init {
            putUserData(CodeCompletionHandlerBase.DIRECT_INSERTION, true)
            putUserData(MultiCaretCompletion.SERVER_ITEM, true)
        }

        override fun getLookupString() = text

        override fun handleInsert(context: InsertionContext) {
            val editor = context.editor
            val document = editor.document
            val caret = editor.caretModel.primaryCaret.offset
            var start = caret
            while (start > 0 && document.charsSequence[start - 1].isLetter()) start--
            WriteCommandAction.runWriteCommandAction(context.project) {
                document.replaceString(start, caret, text)
            }
            editor.caretModel.primaryCaret.moveToOffset(start + text.length - caretBack)
        }
    }
}
