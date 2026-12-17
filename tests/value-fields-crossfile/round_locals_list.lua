---@diagnostic disable: unused-local
-- A hover listing a table another file builds shows each field as a read of it
-- would, though this file reads none of them.
local all = RoundLocals
--    ^ hover: (local) all: {\n  Count: number,\n  Current: RoundRecord,\n  Frame: Frame,\n  MakeRecord: fun(): RoundRecord,\n  Prefix: string,\n  Same: fun(value: T): T,\n  Status: RoundStatus,\n  Version: number\n}
