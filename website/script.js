document.documentElement.classList.add("js");

const navToggle = document.querySelector(".nav-toggle");
const siteNav = document.querySelector(".site-nav");

function setNavOpen(open) {
  if (!navToggle || !siteNav) return;
  navToggle.setAttribute("aria-expanded", String(open));
  navToggle.setAttribute("aria-label", open ? "Закрыть меню" : "Открыть меню");
  siteNav.classList.toggle("is-open", open);
}

navToggle?.addEventListener("click", () => {
  setNavOpen(navToggle.getAttribute("aria-expanded") !== "true");
});

siteNav?.querySelectorAll('a[href^="#"]').forEach((link) => {
  link.addEventListener("click", () => {
    siteNav.querySelectorAll("a").forEach((item) => {
      item.classList.remove("is-active");
      item.removeAttribute("aria-current");
    });
    link.classList.add("is-active");
    link.setAttribute("aria-current", "location");
    setNavOpen(false);
  });
});

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && navToggle?.getAttribute("aria-expanded") === "true") {
    setNavOpen(false);
    navToggle.focus();
  }
});

const desktopNav = window.matchMedia("(min-width: 701px)");
desktopNav.addEventListener("change", (event) => {
  if (event.matches) setNavOpen(false);
});

async function copyText(text) {
  if (navigator.clipboard && window.isSecureContext) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Ниже есть fallback для браузеров с ограниченным Clipboard API.
    }
  }

  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.opacity = "0";
  document.body.append(textarea);
  textarea.select();

  try {
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    textarea.remove();
  }
}

const copyResetTimers = new WeakMap();

document.querySelectorAll("[data-copy]").forEach((button) => {
  button.addEventListener("click", async () => {
    const feedback = button.closest(".terminal")?.querySelector(".copy-feedback");
    const label = button.querySelector("span");
    const iconUse = button.querySelector("use");
    const copied = await copyText(button.dataset.copy || "");

    const previousTimer = copyResetTimers.get(button);
    if (previousTimer) window.clearTimeout(previousTimer);

    if (!copied) {
      const command = button.closest(".terminal__command")?.querySelector("code");
      if (command) {
        const range = document.createRange();
        range.selectNodeContents(command);
        const selection = window.getSelection();
        selection?.removeAllRanges();
        selection?.addRange(range);
      }
      button.classList.remove("is-copied");
      if (label) label.textContent = "Повторить";
      if (iconUse) iconUse.setAttribute("href", "#icon-copy");
      if (feedback) feedback.textContent = "Команда выделена. Нажмите Ctrl+C, чтобы скопировать.";
      return;
    }

    window.getSelection()?.removeAllRanges();

    button.classList.add("is-copied");
    if (label) label.textContent = "Скопировано";
    if (iconUse) iconUse.setAttribute("href", "#icon-check");
    if (feedback) feedback.textContent = "Команда скопирована в буфер обмена.";

    const timer = window.setTimeout(() => {
      button.classList.remove("is-copied");
      if (label) label.textContent = "Копировать";
      if (iconUse) iconUse.setAttribute("href", "#icon-copy");
      if (feedback) feedback.textContent = "";
    }, 2400);
    copyResetTimers.set(button, timer);
  });
});

const glassMotion = window.matchMedia("(hover: hover) and (pointer: fine) and (prefers-reduced-motion: no-preference)");
const glassSurfaces = document.querySelectorAll(".feature-card, .widget");
const glassFrames = new WeakMap();

function resetGlassLight(surface) {
  const frame = glassFrames.get(surface);
  if (frame) cancelAnimationFrame(frame);
  glassFrames.delete(surface);
  surface.style.removeProperty("--glass-x");
  surface.style.removeProperty("--glass-y");
}

function moveGlassLight(event) {
  const surface = event.currentTarget;
  const { clientX, clientY } = event;
  const previousFrame = glassFrames.get(surface);
  if (previousFrame) cancelAnimationFrame(previousFrame);

  const frame = requestAnimationFrame(() => {
    const bounds = surface.getBoundingClientRect();
    surface.style.setProperty("--glass-x", `${clientX - bounds.left}px`);
    surface.style.setProperty("--glass-y", `${clientY - bounds.top}px`);
    glassFrames.delete(surface);
  });
  glassFrames.set(surface, frame);
}

function leaveGlassLight(event) {
  resetGlassLight(event.currentTarget);
}

function syncGlassLight() {
  glassSurfaces.forEach((surface) => {
    surface.removeEventListener("pointermove", moveGlassLight);
    surface.removeEventListener("pointerleave", leaveGlassLight);

    if (glassMotion.matches) {
      surface.addEventListener("pointermove", moveGlassLight, { passive: true });
      surface.addEventListener("pointerleave", leaveGlassLight);
    } else {
      resetGlassLight(surface);
    }
  });
}

glassMotion.addEventListener("change", syncGlassLight);
syncGlassLight();
