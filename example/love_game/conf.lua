-- LÖVE 的启动配置（这不是 Sun 代码，LÖVE 要求它叫 conf.lua、由 Lua 直接执行）。
-- 窗口相关的设置放这里，main.sun 的 love.load 就不用再调 love.window.* 了。
function love.conf(t)
    t.identity = "starfall"              -- 存档/截图目录：%APPDATA%/LOVE/starfall
    t.version = "11.4"
    t.window.title = "STARFALL — a Sun + LÖVE sample"
    t.window.width = 960
    t.window.height = 640
    t.window.resizable = false
    t.window.vsync = 1
    t.modules.physics = false            -- 没用到，省点启动时间
    t.modules.joystick = false
end
