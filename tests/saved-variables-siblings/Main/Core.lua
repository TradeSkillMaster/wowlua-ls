-- Test: a sibling addon's .toc SavedVariables are globals this addon may use too
local function _consume(...) end

MainDB = MainDB or {}

-- Should NOT warn: the archive addon's saved variable, initialized here after
-- loading that addon on demand
if type(MainArchive) ~= "table" then
  MainArchive = {}
end
_consume(MainArchive)

-- Should STILL warn: declared by no .toc in the workspace
MainScratch = {}
-- ^ diag: create-global
