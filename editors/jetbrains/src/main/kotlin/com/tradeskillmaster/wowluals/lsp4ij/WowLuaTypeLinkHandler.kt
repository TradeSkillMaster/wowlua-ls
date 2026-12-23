package com.tradeskillmaster.wowluals.lsp4ij

import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.ProjectManager
import com.intellij.platform.backend.documentation.DocumentationLinkHandler
import com.intellij.platform.backend.documentation.DocumentationTarget
import com.intellij.platform.backend.documentation.LinkResolveResult
import com.redhat.devtools.lsp4ij.LSPIJUtils

/**
 * Resolves a click on a type [WowLuaHoverFeature] linked in a hover to that
 * type's own hover, shown in the same popup (with IntelliJ's back/forward
 * navigation, and Jump to Source to its declaration).
 *
 * A `file://` link in that hover (what a `@see` in the type's doc refers to)
 * opens the file, as LSP4IJ does for the links in its own hovers only.
 */
class WowLuaTypeLinkHandler : DocumentationLinkHandler {
    override fun resolveLink(target: DocumentationTarget, url: String): LinkResolveResult? {
        if (target is WowLuaTypeDocumentationTarget && url.startsWith("file://")) {
            ApplicationManager.getApplication().executeOnPooledThread {
                LSPIJUtils.openInEditor(url, null, true, target.project)
            }
            return LinkResolveResult.resolvedTarget(target)
        }
        val link = HoverTypeLinks.parseHref(url) ?: return null
        val project = ProjectManager.getInstance().openProjects
            .firstOrNull { !it.isDisposed && it.locationHash == link.projectHash } ?: return null
        return LinkResolveResult.resolvedTarget(WowLuaTypeDocumentationTarget(project, link))
    }
}
