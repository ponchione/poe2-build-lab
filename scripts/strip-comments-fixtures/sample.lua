-- luacheck: globals build
-- regular comment stripped
local function calc(a)
    local msg = "-- inside string stays"
    return a + 1 -- trailing stripped
end
return calc
