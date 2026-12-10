if _G._SunIsof==nil then
    local getmt=_G.getmetatable
    _G._SunIsof=function(value,cls)
        local m=getmt(value)
        while m~=nil do
            if m==cls then return true end
            m=getmt(m)
        end
        return false
    end
end
