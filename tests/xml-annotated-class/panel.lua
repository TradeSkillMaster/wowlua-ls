-- Annotations for the frame frames.xml defines, kept beside the XML the way an
-- annotated FrameXML checkout pairs each `.xml` with a `.xml.annotated.lua`.
-- The class declares `Content`, which the XML declares too, but not
-- `CloseButton`, which only the XML declares.

---@class AnnotatedPanel : Frame
---@field Content Frame
AnnotatedPanel = {}
