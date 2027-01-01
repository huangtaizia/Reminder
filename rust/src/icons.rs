use egui::{Color32, ColorImage, Context, Painter, Pos2, Rect, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::sync::Mutex;

const WATER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 16 20" fill="currentColor"><path d="M8 0L1 8C1 12.42 4.13 16 8 16C11.87 16 15 12.42 15 8L8 0ZM8 14.5C5 14.5 2.5 11.84 2.5 8.5L8 2.1L13.5 8.5C13.5 11.84 11 14.5 8 14.5Z"/><path d="M4.5 9.5C4.5 11.43 6.07 13 8 13V11.5C6.9 11.5 6 10.6 6 9.5H4.5Z"/></svg>"##;
const RUN_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 90 82" fill="currentColor"><path d="M42.918 50.129c-1.144 0-2.277-.497-3.054-1.454-1.367-1.685-1.108-4.159.577-5.526l22.419-18.18c1.685-1.364 4.159-1.108 5.526.577 1.366 1.686 1.108 4.159-.577 5.526L45.39 49.251c-.728.591-1.603.878-2.472.878z"/><path d="M71.946 43.083c-1.343 0-2.648-.69-3.381-1.924l-6.608-11.133c-1.108-1.865-.493-4.276 1.372-5.383 1.866-1.107 4.277-.492 5.383 1.373l4.664 7.857 10.793-5.967c1.9-1.05 4.289-.361 5.339 1.537 1.049 1.899.362 4.289-1.537 5.339l-14.128 7.81c-.605.333-1.257.491-1.897.491z"/><path d="M38.608 34.788c-1.203 0-2.391-.551-3.161-1.593-1.29-1.744-.922-4.204.822-5.494l11.837-8.758c1.092-.808 2.525-.995 3.787-.492l14.893 5.92c2.016.801 3.001 3.085 2.199 5.102-.801 2.017-3.086 3-5.101 2.2l-12.862-5.112-10.08 7.458c-.703.569-1.522.769-2.334.769z"/><circle cx="76.622" cy="19.962" r="6.782"/><path d="M20.115 74.459c-1.237 0-2.455-.582-3.219-1.673-1.246-1.776-.816-4.226.96-5.472l15.626-10.962 5.916-11.901c.966-1.943 3.325-2.733 5.266-1.77 1.943.966 2.735 3.324 1.77 5.266l-6.36 12.795c-.292.587-.726 1.091-1.262 1.467L22.368 73.746c-.687.482-1.474.713-2.253.713z"/><path d="M57.856 56.365c-.504 0-1.017-.098-1.511-.304l-14.943-6.235c-2.002-.835-2.948-3.136-2.112-5.138.836-2.002 3.137-2.946 5.138-2.112L59.37 48.81c2.003.835 2.948 3.136 2.113 5.138-.629 1.507-2.089 2.417-3.627 2.417z"/><path d="M50.014 76.82c-.467 0-.943-.083-1.405-.261-2.026-.777-3.039-3.049-2.262-5.075l7.842-20.456c.777-2.026 3.048-3.04 5.075-2.263s3.038 3.049 2.263 5.075l-7.843 20.456c-.629 1.564-2.119 2.524-3.67 2.524z"/><path d="M31.603 45.981H1.964C.879 45.981 0 45.102 0 44.017c0-1.085.879-1.964 1.964-1.964h29.639c1.085 0 1.964.879 1.964 1.964 0 1.085-.88 1.964-1.964 1.964z"/><path d="M27.581 35.524H9.204c-1.085 0-1.964-.879-1.964-1.964s.879-1.964 1.964-1.964h18.377c1.085 0 1.964.879 1.964 1.964s-.879 1.964-1.964 1.964z"/><path d="M25.168 56.438H9.204c-1.085 0-1.964-.879-1.964-1.964s.879-1.964 1.964-1.964h15.964c1.085 0 1.964.879 1.964 1.964s-.879 1.964-1.964 1.964z"/></svg>"##;
const EMAIL_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 20 16" fill="currentColor"><path d="M18 0H2C0.9 0 0 0.9 0 2V14C0 15.1 0.9 16 2 16H18C19.1 16 20 15.1 20 14V2C20 0.9 19.1 0 18 0ZM18 4L10 9L2 4V2L10 7L18 2V4Z"/></svg>"##;
const COFFEE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 18 18" fill="currentColor"><path d="M14 6H2V12C2 13.66 3.34 15 5 15H11C12.66 15 14 13.66 14 12V11H15C16.1 11 17 10.1 17 9C17 7.9 16.1 7 15 7H14V6ZM15 9H14V8H15C15.55 8 16 8.45 16 9C16 9.55 15.55 10 15 10V9ZM3 12V7H13V12C13 13.1 12.1 14 11 14H5C3.9 14 3 13.1 3 12Z"/><path d="M5 3C5 2.45 5.45 2 6 2C6 1.45 6.45 1 7 1C7 1.55 6.55 2 6 2C6 2.55 5.55 3 5 3Z"/><path d="M8 3C8 2.45 8.45 2 9 2C9 1.45 9.45 1 10 1C10 1.55 9.55 2 9 2C9 2.55 8.55 3 8 3Z"/></svg>"##;
const REST_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>"##;
const CHARGE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 24 24" fill="currentColor"><path d="M19 3H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 16H5V5h14v14z"/><path d="M7 10h2v2H7zm0-4h2v2H7zm0 8h2v2H7zm4-8h10v2H11zm0 4h10v2H11zm0 4h8v2H11z"/></svg>"##;
const EYES_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 20 14" fill="currentColor"><path d="M10 0C5.45 0 1.57 2.93 0 7C1.57 11.07 5.45 14 10 14C14.55 14 18.43 11.07 20 7C18.43 2.93 14.55 0 10 0ZM10 11.5C7.52 11.5 5.5 9.48 5.5 7C5.5 4.52 7.52 2.5 10 2.5C12.48 2.5 14.5 4.52 14.5 7C14.5 9.48 12.48 11.5 10 11.5ZM10 4.5C8.62 4.5 7.5 5.62 7.5 7C7.5 8.38 8.62 9.5 10 9.5C11.38 9.5 12.5 8.38 12.5 7C12.5 5.62 11.38 4.5 10 4.5Z"/></svg>"##;
const FOOD_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 24 24" fill="currentColor"><path d="M11 9H9V2H7v7H5V2H3v7c0 2.12 1.66 3.84 3.75 3.97V22h2.5v-9.03C11.34 12.84 13 11.12 13 9V2h-2v7zm5-3v8h2.5v8H21V2c-2.76 0-5 2.24-5 4z"/></svg>"##;
const STRETCH_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 24 24" fill="currentColor"><path d="M15 7.5V2H9v5.5l3 3 3-3zM7.5 9H2v6h5.5l3-3-3-3zM9 16.5V22h6v-5.5l-3-3-3 3zM16.5 9l-3 3 3 3H22V9h-5.5z"/></svg>"##;
const BIKE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 20 16" fill="none" stroke="currentColor" stroke-width="1.3"><circle cx="4" cy="12" r="3"/><circle cx="16" cy="12" r="3"/><circle cx="13" cy="3" r="1.5" fill="currentColor" stroke="none"/><path d="M7 4H11L14 9H8L7 4Z"/><path d="M8 9L4 12"/><path d="M14 9L16 12"/><path d="M11 3L14 9"/></svg>"##;
const MEDITATE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 20 20" fill="currentColor"><circle cx="10" cy="3" r="2"/><path d="M10 6C10 6 7 7 5 9C7 9 9 9.5 10 11C11 9.5 13 9 15 9C13 7 10 6 10 6Z"/><path d="M3 12C3 12 5 11 7 12L10 15L13 12C15 11 17 12 17 12C17 12 14 13 13 15L10 19L7 15C6 13 3 12 3 12Z"/></svg>"##;
const FOLDER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 20 18" fill="currentColor"><path d="M18 4H10L8 2H2C0.9 2 0 2.9 0 4V14C0 15.1 0.9 16 2 16H18C19.1 16 20 15.1 20 14V6C20 4.9 19.1 4 18 4ZM18 14H2V4H7.17L9.17 6H18V14Z"/></svg>"##;

const CLOCK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10 10-4.5 10-10S17.5 2 12 2zm.5 5v5.25l4.5 2.67-.75 1.23L11 13V7h1.5z"/></svg>"##;
const REPEAT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 426 512.288" fill="currentColor"><path d="M52.707 232.055c0 14.554-11.799 26.353-26.354 26.353C11.799 258.408 0 246.609 0 232.055v-37.736c0-35.539 14.521-67.83 37.915-91.222 23.393-23.394 55.684-37.915 91.222-37.915h206.748L314.6 45.652c-10.688-9.834-11.379-26.473-1.545-37.161 9.834-10.688 26.473-11.378 37.161-1.545l67.239 61.692c10.687 9.834 11.378 26.473 1.544 37.161a26.017 26.017 0 01-1.558 1.558l-66.734 66.622c-10.29 10.232-26.929 10.187-37.161-.102-10.232-10.289-10.187-26.929.102-37.16l18.859-18.829h-203.37c-20.993 0-40.097 8.607-53.959 22.471-13.864 13.862-22.471 32.967-22.471 53.96v37.736zM111.4 466.636c10.688 9.834 11.379 26.473 1.545 37.161-9.834 10.688-26.473 11.378-37.161 1.545L8.545 443.649c-10.687-9.833-11.378-26.472-1.544-37.161a26.622 26.622 0 011.558-1.558l66.734-66.621c10.29-10.232 26.929-10.187 37.161.102 10.232 10.289 10.187 26.929-.102 37.16L93.493 394.4h203.37c20.993 0 40.097-8.607 53.959-22.471 13.864-13.862 22.471-32.967 22.471-53.96v-37.736c0-14.554 11.799-26.353 26.354-26.353 14.554 0 26.353 11.799 26.353 26.353v37.736c0 35.539-14.521 67.83-37.915 91.222-23.393 23.394-55.684 37.915-91.222 37.915H90.115l21.285 19.53z"/></svg>"##;
const REPEAT_ONE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 426 512.289" fill="currentColor"><path d="M52.706 232.055c0 14.555-11.798 26.354-26.353 26.354C11.799 258.409 0 246.61 0 232.055v-37.736c0-35.538 14.523-67.83 37.915-91.222 23.392-23.392 55.684-37.915 91.222-37.915h206.748L314.6 45.652c-10.688-9.834-11.379-26.473-1.545-37.161 9.834-10.688 26.473-11.378 37.161-1.545l67.239 61.693c10.688 9.833 11.378 26.472 1.545 37.161a26.95 26.95 0 01-1.559 1.558l-66.734 66.621c-10.289 10.232-26.929 10.188-37.16-.102-10.233-10.289-10.188-26.929.101-37.16l18.859-18.829h-203.37c-20.99 0-40.095 8.608-53.959 22.472-13.864 13.864-22.472 32.968-22.472 53.959v37.736zM206.559 333.5V223.359c-8.53 7.463-18.686 13.674-32.71 15.334v-38.232c12.802-1.24 34.335-10.272 41.298-21.672h37.005V333.5h-45.593zM111.4 466.637c10.688 9.834 11.379 26.473 1.545 37.161-9.834 10.688-26.473 11.378-37.161 1.545L8.545 443.65C-2.143 433.817-2.833 417.177 7 406.489a26.95 26.95 0 011.559-1.558l66.734-66.621c10.289-10.232 26.929-10.188 37.16.101 10.233 10.29 10.188 26.929-.101 37.161l-18.859 18.829h203.37c20.993 0 40.097-8.608 53.959-22.472 13.864-13.862 22.472-32.966 22.472-53.959v-37.736c0-14.555 11.798-26.354 26.353-26.354 14.554 0 26.353 11.799 26.353 26.354v37.736c0 35.538-14.521 67.83-37.915 91.222-23.392 23.394-55.684 37.915-91.222 37.915H90.115l21.285 19.53z"/></svg>"##;
const PAUSED_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M18 11h-5.18C12.4 9.84 11.3 9 10 9c-1.66 0-3 1.34-3 3s1.34 3 3 3c1.3 0 2.4-.84 2.82-2H18v2l3-3-3-3v2zM10 13c-.55 0-1-.45-1-1s.45-1 1-1 1 .45 1 1-.45 1-1 1z"/></svg>"##;
const EDIT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04c.39-.39.39-1.02 0-1.41l-2.34-2.34c-.39-.39-1.02-.39-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z"/></svg>"##;
const DELETE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M6 19c0 1.1.9 2 2 2h8c1.1 0 2-.9 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z"/></svg>"##;
const BELL_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M12 22c1.1 0 2-.9 2-2h-4c0 1.1.9 2 2 2zm6-6V11c0-3.07-1.63-5.64-4.5-6.32V4c0-.83-.67-1.5-1.5-1.5s-1.5.67-1.5 1.5v.68C7.64 5.36 6 7.92 6 11v5l-2 2v1h16v-1l-2-2z"/></svg>"##;
const PLUS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z"/></svg>"##;
const FOLDER2_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M20 6H12L10 4H4C2.9 4 2 4.9 2 6V18C2 19.1 2.9 20 4 20H20C21.1 20 22 19.1 22 18V8C22 6.9 21.1 6 20 6ZM20 18H4V6H9.17L11.17 8H20V18Z"/></svg>"##;
const POWER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M13 3H11V13H13V3ZM17.83 5.17L16.41 6.59C17.99 7.86 19 9.81 19 12C19 15.87 15.87 19 12 19C8.13 19 5 15.87 5 12C5 9.81 6.01 7.86 7.58 6.58L6.17 5.17C4.23 6.82 3 9.26 3 12C3 16.97 7.03 21 12 21C16.97 21 21 16.97 21 12C21 9.26 19.77 6.82 17.83 5.17Z"/></svg>"##;
const SETTINGS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M19.14 12.94c.04-.3.06-.61.06-.94 0-.32-.02-.64-.07-.94l2.03-1.58c.18-.14.23-.41.12-.61l-1.92-3.32c-.12-.22-.37-.29-.59-.22l-2.39.96c-.5-.38-1.03-.7-1.62-.94l-.36-2.54c-.04-.24-.24-.41-.48-.41h-3.84c-.24 0-.43.17-.47.41l-.36 2.54c-.59.24-1.13.57-1.62.94l-2.39-.96c-.22-.08-.47 0-.59.22L2.74 8.87c-.12.21-.08.47.12.61l2.03 1.58c-.05.3-.09.63-.09.94s.02.64.07.94l-2.03 1.58c-.18.14-.23.41-.12.61l1.92 3.32c.12.22.37.29.59.22l2.39-.96c.5.38 1.03.7 1.62.94l.36 2.54c.05.24.24.41.48.41h3.84c.24 0 .44-.17.47-.41l.36-2.54c.59-.24 1.13-.56 1.62-.94l2.39.96c.22.08.47 0 .59-.22l1.92-3.32c.12-.22.07-.47-.12-.61l-2.01-1.58zM12 15.6c-1.98 0-3.6-1.62-3.6-3.6s1.62-3.6 3.6-3.6 3.6 1.62 3.6 3.6-1.62 3.6-3.6 3.6z"/></svg>"##;
const PENCIL_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04c.39-.39.39-1.02 0-1.41l-2.34-2.34c-.39-.39-1.02-.39-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z"/></svg>"##;
const EYE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="14" viewBox="0 0 20 14" fill="currentColor"><path d="M10 0C5.45 0 1.57 2.93 0 7C1.57 11.07 5.45 14 10 14C14.55 14 18.43 11.07 20 7C18.43 2.93 14.55 0 10 0ZM10 11.5C7.52 11.5 5.5 9.48 5.5 7C5.5 4.52 7.52 2.5 10 2.5C12.48 2.5 14.5 4.52 14.5 7C14.5 9.48 12.48 11.5 10 11.5ZM10 4.5C8.62 4.5 7.5 5.62 7.5 7C7.5 8.38 8.62 9.5 10 9.5C11.38 9.5 12.5 8.38 12.5 7C12.5 5.62 11.38 4.5 10 4.5Z"/></svg>"##;
const CHECK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M9 16.17L4.83 12l-1.42 1.41L9 19 21 7l-1.41-1.41z"/></svg>"##;
const BOLT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="20" viewBox="0 0 12 20" fill="currentColor"><path d="M6.5 0L0 11H5.5V20L12 9H6.5V0Z"/></svg>"##;
const SAVE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 11 11" fill="currentColor"><path d="M9 0H2C0.9 0 0 0.9 0 2V9C0 10.1 0.9 11 2 11H9C10.1 11 11 10.1 11 9V2L9 0ZM5.5 9.5C4.12 9.5 3 8.38 3 7C3 5.62 4.12 4.5 5.5 4.5C6.88 4.5 8 5.62 8 7C8 8.38 6.88 9.5 5.5 9.5ZM7 3H2V1H7V3Z"/></svg>"##;

pub struct ReminderIconDef {
    pub id: &'static str,
    pub label: &'static str,
    pub svg: &'static str,
}

pub const ICONS: &[ReminderIconDef] = &[
    ReminderIconDef { id: "water", label: "Uống nước", svg: WATER_SVG },
    ReminderIconDef { id: "run", label: "Vận động", svg: RUN_SVG },
    ReminderIconDef { id: "email", label: "Gửi email", svg: EMAIL_SVG },
    ReminderIconDef { id: "coffee", label: "Uống cafe", svg: COFFEE_SVG },
    ReminderIconDef { id: "rest", label: "Nghỉ ngơi", svg: REST_SVG },
    ReminderIconDef { id: "charge", label: "Nhắc khéo", svg: CHARGE_SVG },
    ReminderIconDef { id: "eyes", label: "Nghỉ mắt", svg: EYES_SVG },
    ReminderIconDef { id: "food", label: "Ăn uống", svg: FOOD_SVG },
    ReminderIconDef { id: "stretch", label: "Giải trí", svg: STRETCH_SVG },
    ReminderIconDef { id: "bike", label: "Đạp xe", svg: BIKE_SVG },
    ReminderIconDef { id: "meditate", label: "Thiền", svg: MEDITATE_SVG },
    ReminderIconDef { id: "folder", label: "Tài liệu", svg: FOLDER_SVG },
];

const EXTRA_ICONS: &[(&str, &str)] = &[
    ("clock", CLOCK_SVG),
    ("repeat", REPEAT_SVG),
    ("repeat_one", REPEAT_ONE_SVG),
    ("paused", PAUSED_SVG),
    ("edit", EDIT_SVG),
    ("delete", DELETE_SVG),
    ("bell", BELL_SVG),
    ("plus", PLUS_SVG),
    ("folder2", FOLDER2_SVG),
    ("power", POWER_SVG),
    ("settings", SETTINGS_SVG),
    ("pencil", PENCIL_SVG),
    ("eye", EYE_SVG),
    ("check", CHECK_SVG),
    ("bolt", BOLT_SVG),
    ("save", SAVE_SVG),
];

pub fn resolve_icon_id(icon_value: &str) -> Option<&'static str> {
    if let Some(found) = ICONS.iter().find(|i| i.id == icon_value) {
        return Some(found.id);
    }
    let mapped = match icon_value {
        "💧" | "💉" => "water",
        "🏃" => "run",
        "✉️" | "✉" => "email",
        "☕" => "coffee",
        "🧘" | "🌙" => "rest",
        "⚡" | "📋" | "📝" => "charge",
        "👀" => "eyes",
        "🍎" => "food",
        "🚲" => "bike",
        "🌈" => "meditate",
        "🎮" => "stretch",
        "📁" | "🎥" => "folder",
        _ => return None,
    };
    Some(mapped)
}

/// Size the brand logo is drawn at, in points.
const LOGO_POINTS: f32 = 64.0;

pub struct IconSet {
    textures: HashMap<&'static str, TextureHandle>,
    /// The brand logo and the size (in texture pixels) it was made at;
    /// size 0 until it is first drawn.
    logo: Mutex<(usize, TextureHandle)>,
}

fn empty_texture(ctx: &Context, name: &str) -> TextureHandle {
    ctx.load_texture(
        name,
        ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]),
        TextureOptions::LINEAR,
    )
}

#[cfg(test)]
mod tests {
    use super::logo_pixels;

    #[test]
    fn the_icon_labels_are_vietnamese() {
        for icon in super::ICONS {
            assert!(icon.label.chars().all(|c| c.is_alphabetic() || c == ' '), "{}: {:?}", icon.id, icon.label);
        }
        assert_eq!(super::ICONS[0].label, "Uống nước");
        assert_eq!(super::ICONS[7].label, "Ăn uống");
        // The emoji the reminders saved by the Electron app hold.
        assert_eq!(super::resolve_icon_id("💧"), Some("water"));
        assert_eq!(super::resolve_icon_id("⚡"), Some("charge"));
        assert_eq!(super::resolve_icon_id("📁"), Some("folder"));
    }

    #[test]
    fn the_resampled_logo_keeps_its_colors_and_its_transparent_margin() {
        fn at(px: &[u8], x: usize, y: usize) -> [u8; 4] {
            let i = (y * 64 + x) * 4;
            [px[i], px[i + 1], px[i + 2], px[i + 3]]
        }
        for (name, straight) in [("premul", false), ("straight", true)] {
            let px = logo_pixels(64, straight).unwrap();
            assert_eq!(px.len(), 64 * 64 * 4);
            // The corner lies outside the rounded logo.
            assert!(at(&px, 0, 0)[3] == 0, "{:?}", at(&px, 0, 0));
            // The centre is opaque (the calendar sheet).
            assert_eq!(at(&px, 32, 32)[3], 255, "{:?}", at(&px, 32, 32));
            // The logo is mostly blue and purple, not white: many pixels
            // with more blue than red, and a fully opaque one among them.
            let blue = px
                .chunks_exact(4)
                .filter(|c| c[3] == 255 && u16::from(c[2]) > u16::from(c[0]) + 100)
                .count();
            assert!(blue > 1500, "{name}: {blue} blue pixels");
            let _ = image::save_buffer(
                format!("target/logo64-{name}.png"),
                &px,
                64,
                64,
                image::ExtendedColorType::Rgba8,
            );
        }
    }
}

/// The brand logo (`assets/icon.png`) resampled to `pixels` Ã— `pixels`:
/// in one step from the original, on premultiplied floating-point colors
/// (the mean of the source pixels under each one).
/// Resampled as plain bytes, the edge between the logo and its transparent
/// margin takes a dark fringe from the color of the transparent pixels;
/// drawn from a texture of another size, the GPU resamples the logo
/// without anti-aliasing. Premultiplied unless `straight_alpha`.
pub fn logo_pixels(pixels: u32, straight_alpha: bool) -> Option<Vec<u8>> {
    let bytes: &[u8] = include_bytes!("../assets/icon.png");
    let source = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = (source.width(), source.height());
    let premultiplied = image::Rgba32FImage::from_fn(w, h, |x, y| {
        let px = source.get_pixel(x, y).0;
        let a = f32::from(px[3]) / 255.0;
        image::Rgba([f32::from(px[0]) / 255.0 * a, f32::from(px[1]) / 255.0 * a, f32::from(px[2]) / 255.0 * a, a])
    });
    let byte = |c: f32| (c * 255.0).round().clamp(0.0, 255.0) as u8;
    Some(averaged(&premultiplied, pixels)
        .iter()
        .flat_map(|px| {
            let a = byte(px[3]);
            if straight_alpha && a > 0 {
                [byte(px[0] / px[3]), byte(px[1] / px[3]), byte(px[2] / px[3]), a]
            } else {
                [byte(px[0]), byte(px[1]), byte(px[2]), a]
            }
        })
        .collect())
}

/// The original image at `pixels` × `pixels`: each pixel is the average
/// (the premultiplied colors, in f32) of the source pixels over it.
fn averaged(premultiplied: &image::Rgba32FImage, pixels: u32) -> Vec<[f32; 4]> {
    let (w, h) = (premultiplied.width() as usize, premultiplied.height() as usize);
    let n = pixels as usize;
    let buckets = |len: usize| (0..n).map(move |i| i * len / n..((i + 1) * len / n).max(i * len / n + 1));
    let mean = |xs: std::ops::Range<usize>, get: &mut dyn FnMut(usize) -> [f32; 4]| -> [f32; 4] {
        let mut sum = [0.0_f32; 4];
        for x in xs.clone() {
            let px = get(x);
            for k in 0..4 {
                sum[k] += px[k];
            }
        }
        let inv = 1.0 / xs.len() as f32;
        sum.map(|c| c * inv)
    };
    // Rows, then columns: every source pixel counts the same.
    let mut rows: Vec<[f32; 4]> = Vec::with_capacity(h * n);
    for y in 0..h {
        for xs in buckets(w) {
            rows.push(mean(xs, &mut |x| premultiplied.get_pixel(x as u32, y as u32).0));
        }
    }
    let mut out = Vec::with_capacity(n * n);
    for ys in buckets(h) {
        for ox in 0..n {
            out.push(mean(ys.clone(), &mut |y| rows[y * n + ox]));
        }
    }
    out
}

/// The brand logo as a texture of exactly the `pixels` Ã— `pixels` it is
/// drawn at.
fn logo_texture(ctx: &Context, pixels: usize) -> Option<TextureHandle> {
    let rgba = logo_pixels(pixels as u32, false)?;
    let image = ColorImage::from_rgba_premultiplied([pixels, pixels], &rgba);
    Some(ctx.load_texture(format!("app-logo-{pixels}"), image, TextureOptions::LINEAR))
}

fn rasterize_svg(svg: &str, target: f32) -> Option<(usize, usize, Vec<u8>)> {
    let white = svg.replace("currentColor", "#ffffff");
    let tree = usvg::Tree::from_str(&white, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let size = tree.size();
    let w = size.width();
    let h = size.height();
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let scale = target / w.max(h);
    let out_w = ((w * scale).ceil() as u32).max(1);
    let out_h = ((h * scale).ceil() as u32).max(1);
    let mut pixmap = tiny_skia::Pixmap::new(out_w, out_h)?;
    let ts = tiny_skia::Transform::from_scale(out_w as f32 / w, out_h as f32 / h);
    resvg::render(&tree, ts, &mut pixmap.as_mut());
    Some((out_w as usize, out_h as usize, pixmap.data().to_vec()))
}

fn make_icon_texture(ctx: &Context, key: &'static str, svg: &str, size: f32) -> TextureHandle {
    match rasterize_svg(svg, size * 2.0) {
        Some((w, h, rgba)) => {
            let img = ColorImage::from_rgba_premultiplied([w, h], &rgba);
            ctx.load_texture(format!("icon-{key}"), img, TextureOptions::LINEAR)
        }
        None => ctx.load_texture(
            format!("icon-{key}-empty"),
            ColorImage::from_rgba_premultiplied([1, 1], &[0, 0, 0, 0]),
            TextureOptions::LINEAR,
        ),
    }
}

impl IconSet {
    pub fn new(ctx: &Context) -> Self {
        let mut textures = HashMap::new();
        for def in ICONS {
            textures.insert(def.id, make_icon_texture(ctx, def.id, def.svg, 40.0));
        }
        for (key, svg) in EXTRA_ICONS {
            textures.insert(*key, make_icon_texture(ctx, key, svg, 24.0));
        }

        Self {
            textures,
            logo: Mutex::new((0, empty_texture(ctx, "app-logo-empty"))),
        }
    }

    /// The brand logo for the window's current zoom: a texture of exactly
    /// the pixels the logo covers on screen, made again when the zoom
    /// changes. (Drawn from a texture of another size, the GPU resamples
    /// it without anti-aliasing: the logo looked ragged.)
    pub fn logo(&self, ctx: &Context) -> TextureHandle {
        let pixels = (LOGO_POINTS * ctx.pixels_per_point()).round().clamp(1.0, 1024.0) as usize;
        let mut logo = self.logo.lock().unwrap_or_else(|e| e.into_inner());
        if logo.0 != pixels {
            if let Some(texture) = logo_texture(ctx, pixels) {
                *logo = (pixels, texture);
            }
        }
        logo.1.clone()
    }

    fn draw_fit_in(&self, p: &Painter, name: &str, rect: Rect, tint: Color32) -> bool {
        let Some(tex) = self.textures.get(name) else {
            return false;
        };
        let size = tex.resolution_vec2();
        if size.x <= 0.0 || size.y <= 0.0 {
            return false;
        }
        let scale = (rect.width() / size.x).min(rect.height() / size.y);
        let draw_size = size * scale;
        let draw_rect = Rect::from_center_size(rect.center(), draw_size);
        p.image(tex.id(), draw_rect, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)), tint);
        true
    }

    /// Draw icon scaled to fit `rect` (centered), tinted with `tint`.
    pub fn draw(&self, p: &Painter, name: &str, rect: Rect, tint: Color32) -> bool {
        self.draw_fit_in(p, name, rect, tint)
    }

    /// Draw icon centered at `center`, with the longest side = `size`.
    pub fn draw_centered(&self, p: &Painter, name: &str, center: Pos2, size: f32, tint: Color32) -> bool {
        let rect = Rect::from_center_size(center, egui::vec2(size, size));
        self.draw_fit_in(p, name, rect, tint)
    }
}
