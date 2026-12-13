package com.tradeskillmaster.wowluals.lsp4ij

import com.intellij.codeInsight.completion.CodeCompletionHandlerBase
import com.intellij.codeInsight.completion.CompletionContributor
import com.intellij.codeInsight.completion.CompletionParameters
import com.intellij.codeInsight.completion.CompletionResultSet
import com.intellij.codeInsight.completion.InsertHandler
import com.intellij.codeInsight.lookup.LookupElement
import com.intellij.codeInsight.lookup.LookupElementDecorator
import com.intellij.openapi.command.WriteCommandAction
import com.intellij.openapi.editor.Caret
import com.intellij.openapi.editor.Editor
import com.intellij.openapi.util.Key

/**
 * Completes at every caret with the same text as the primary one.
 *
 * LSP4IJ marks each completion item `DIRECT_INSERTION`: the item inserts itself,
 * so IntelliJ calls its `handleInsert` once and skips its per-caret pass, and LSP4IJ
 * applies the server's text edit at the primary caret only. With several carets (a
 * column selection), the others kept what was typed. Our server's items are wrapped
 * (by [WowLuaMultiCaretCompletionContributor]) so that the change LSP4IJ makes at the
 * primary caret is then made at each other caret whose text is the same there.
 */
object MultiCaretCompletion {
    /** Set on the lookup elements of our server's completion items. */
    val SERVER_ITEM: Key<Boolean> = Key.create("wowlua.serverCompletionItem")

    /** Inserts the item it decorates, then the same change at the other carets. */
    val insertHandler = InsertHandler<LookupElement> { context, item ->
        insertAtEveryCaret(context.editor) { item.handleInsert(context) }
    }

    /** Whether [element] needs wrapping: one of our server's items, inserting itself. */
    fun insertsAtPrimaryCaretOnly(element: LookupElement): Boolean =
        element.getUserData(SERVER_ITEM) == true &&
            element.getUserData(CodeCompletionHandlerBase.DIRECT_INSERTION) != null

    /** Runs [insert], which completes at the primary caret, and repeats its change at the other carets. */
    fun insertAtEveryCaret(editor: Editor, insert: () -> Unit) {
        val caretModel = editor.caretModel
        if (caretModel.caretCount < 2) {
            insert()
            return
        }
        val document = editor.document
        val primary = caretModel.primaryCaret
        val caretOffset = primary.offset
        // A caret with a selection would have its selection replaced; leave it be.
        val others = caretModel.allCarets.filter { it != primary && !it.hasSelection() }.map { it to it.offset }
        val oldText = document.text
        insert()
        val newText = document.text
        val change = Change.at(oldText, newText, caretOffset) ?: return
        val edits = change.otherSites(oldText, others)
        if (edits.isEmpty()) return

        val caretInChange = primary.offset - change.start
        val selectionInChange = if (primary.hasSelection()) {
            (primary.selectionStart - change.start)..(primary.selectionEnd - change.start)
        } else {
            null
        }
        WriteCommandAction.runWriteCommandAction(editor.project) {
            // From the last site to the first, so each edit leaves the offsets of the
            // sites before it as they were.
            for ((caret, start) in edits.sortedByDescending { it.second }) {
                val at = change.newOffset(start)
                document.replaceString(at, at + change.oldFragment.length, change.newFragment)
                if (!caret.isValid) continue
                caret.removeSelection()
                caret.moveToOffset(at + caretInChange.coerceIn(0, change.newFragment.length))
                if (selectionInChange != null &&
                    selectionInChange.first >= 0 && selectionInChange.last <= change.newFragment.length
                ) {
                    caret.setSelection(at + selectionInChange.first, at + selectionInChange.last)
                }
            }
        }
    }

    /**
     * The change completing made around the primary caret, as the text from [start]
     * to [oldEnd] before it ([oldFragment]) replaced by [newFragment]. It spans the
     * caret and extends to the ends of the words at its edges, so that another caret
     * matches it only on the same word: `se|` completed to `self` is `se` → `self`,
     * not an insertion of `lf`, which would also complete `sel|` to `sellf`.
     */
    internal class Change private constructor(
        val start: Int,
        private val oldEnd: Int,
        val oldFragment: String,
        val newFragment: String,
        /** Chars of [oldFragment] before the caret. */
        private val beforeCaret: Int,
        /** The chars on either side of [oldFragment], as [neighbor] gives them. */
        private val before: Char,
        private val after: Char,
    ) {
        private val delta = newFragment.length - oldFragment.length

        /** Where a site starting at [oldOffset], outside this change, starts after it. */
        fun newOffset(oldOffset: Int): Int = if (oldOffset < oldEnd) oldOffset else oldOffset + delta

        /**
         * The other carets this change applies at, each with where its own copy of
         * [oldFragment] starts in [oldText]: the carets with the same word between the
         * same characters, apart from this change and from each other. The characters
         * count because the server's edit depends on them: what precedes an empty word
         * (`a.|` but not `foo(|`), a `(` after a function name, which leaves out the
         * call's own, and a string's closing quote.
         */
        fun otherSites(oldText: String, carets: List<Pair<Caret, Int>>): List<Pair<Caret, Int>> {
            val sites = mutableListOf<Pair<Caret, Int>>()
            var lastEnd = 0
            for ((caret, offset) in carets.sortedBy { it.second }) {
                val siteStart = offset - beforeCaret
                val siteEnd = siteStart + oldFragment.length
                // Before the text, or overlapping the site before it.
                if (siteStart < lastEnd || siteEnd > oldText.length) continue
                if (siteStart < oldEnd && start < siteEnd) continue // overlaps this change
                if (!oldText.startsWith(oldFragment, siteStart)) continue
                if (neighbor(oldText, siteStart - 1) != before || neighbor(oldText, siteEnd) != after) continue
                sites += caret to siteStart
                lastEnd = siteEnd
            }
            return sites
        }

        companion object {
            /** The change from [oldText] to [newText] at [caret], or null when there's none to repeat. */
            fun at(oldText: String, newText: String, caret: Int): Change? {
                if (oldText == newText) return null
                val shorter = minOf(oldText.length, newText.length)
                var prefix = 0
                while (prefix < shorter && oldText[prefix] == newText[prefix]) prefix++
                var suffix = 0
                while (suffix < shorter - prefix &&
                    oldText[oldText.length - 1 - suffix] == newText[newText.length - 1 - suffix]
                ) suffix++
                var start = minOf(prefix, caret)
                var oldEnd = maxOf(oldText.length - suffix, caret)
                var newEnd = oldEnd + newText.length - oldText.length
                while (start > 0 && isWordChar(oldText[start - 1])) start--
                while (oldEnd < oldText.length && isWordChar(oldText[oldEnd])) {
                    oldEnd++
                    newEnd++
                }
                val oldFragment = oldText.substring(start, oldEnd)
                val newFragment = newText.substring(start, newEnd)
                // Not one change on the caret's line: edits elsewhere too, or at every caret already.
                if ('\n' in oldFragment) return null
                // Several lines are written for the primary caret's place: "Annotate function"
                // inserts the `@param`s of the function below it.
                if ('\n' in newFragment) return null
                return Change(
                    start, oldEnd, oldFragment, newFragment, caret - start,
                    neighbor(oldText, start - 1), neighbor(oldText, oldEnd),
                )
            }

            private fun isWordChar(c: Char) = c == '_' || c.isLetterOrDigit()

            /** The char at [index] in [text], with any whitespace, or none, as a space. */
            private fun neighbor(text: String, index: Int): Char {
                val c = text.getOrNull(index) ?: return ' '
                return if (c.isWhitespace()) ' ' else c
            }
        }
    }
}

/**
 * Wraps our server's completion items in a multi-caret completion with
 * [MultiCaretCompletion.insertHandler]. Registered first, before LSP4IJ's
 * contributor, and steps in only with several carets in a file our server serves,
 * so every other completion runs as it would without it.
 */
class WowLuaMultiCaretCompletionContributor : CompletionContributor() {
    override fun fillCompletionVariants(parameters: CompletionParameters, result: CompletionResultSet) {
        if (parameters.editor.caretModel.caretCount < 2) return
        val name = parameters.originalFile.name
        if (!name.endsWith(".lua", ignoreCase = true) && !name.endsWith(".toc", ignoreCase = true)) return
        result.runRemainingContributors(parameters) { completion ->
            val element = completion.lookupElement
            result.passResult(
                if (MultiCaretCompletion.insertsAtPrimaryCaretOnly(element)) {
                    completion.withLookupElement(
                        LookupElementDecorator.withDelegateInsertHandler(element, MultiCaretCompletion.insertHandler),
                    )
                } else {
                    completion
                },
            )
        }
    }
}
