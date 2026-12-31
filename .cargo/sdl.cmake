# SDL has its video part only because the camera needs it (src/camera.rs): the window is Qt's. Without
# these, no packages of X11, Wayland and the like are needed to build it.
foreach(part SDL_X11 SDL_WAYLAND SDL_KMSDRM SDL_OPENGL SDL_OPENGLES SDL_VULKAN)
    set(${part} OFF CACHE BOOL "" FORCE)
endforeach()
