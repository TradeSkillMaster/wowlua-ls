-- Test: an options addon resetting its main addon's saved variables
local function _consume(...) end

-- Should NOT warn: declared by the sibling Main.toc
MainCharDB = {}
MainDB = {}
_consume(MainDB, MainCharDB)

-- Should STILL warn: declared by no .toc in the workspace
OptionsScratch = {}
-- ^ diag: create-global
_consume(UndeclaredGlobal)
--       ^ diag: undefined-global
