-- luacheck: globals build
local function calc(a)
    local msg = "-- inside string stays"
    return a + 1
end
return calc
