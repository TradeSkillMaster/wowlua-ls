-- Methods of tables another file makes into Ace addons.
local _, ns = ...

function ns.object.OnDisable() end
function ns.object:UnusedOtherFileMethod() end
function GlobalObject.OnInitialize() end
function GlobalObject:UnusedGlobalObjectMethod() end
function ObjectClass.OnModuleCreated() end
function ObjectClass:UnusedObjectClassMethod() end
