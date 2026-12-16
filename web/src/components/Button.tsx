import type { ButtonHTMLAttributes, ReactNode } from "react";

/**
 * 全站唯一图标按钮模板：正方形点击区、图标严格几何居中、同一 hover / focus 表现。
 * 关闭、退出、收起等纯图标动作都走这里，不再为单个按钮另写一套 CSS。
 */
export interface ButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type"> {
  variant?: "primary" | "secondary";
  size?: "md" | "sm";
  type?: "button" | "submit" | "reset";
}

/** 全站唯一文字按钮模板：主/次只换语义色，尺寸、圆角、hover、焦点完全共用。 */
export function Button({
  variant = "secondary",
  size = "md",
  type = "button",
  className = "",
  ...rest
}: ButtonProps) {
  const classes = [
    "ui-button",
    `ui-button-${variant}`,
    size === "sm" ? "is-sm" : "",
    className,
  ].filter(Boolean).join(" ");
  return <button type={type} className={classes} {...rest} />;
}

export interface IconButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "aria-label" | "type"> {
  /** 无障碍名称，同时作为未显式传入 title 时的提示。 */
  label: string;
  type?: "button" | "submit" | "reset";
  /** 共享模板的两种轮廓：默认小圆角方形；放在圆形胶囊里的退出按钮用圆形。 */
  shape?: "rounded" | "circle";
  /** 共享模板的两种尺寸：常规 22px；紧凑胶囊内用 16px。 */
  size?: "md" | "sm";
  children?: ReactNode;
}

/** 统一的关闭/退出图标：对称 SVG 对角线，不依赖字体字形基线。 */
export function CloseIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
      <path d="M2 2l6 6M8 2L2 8" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
    </svg>
  );
}

export function IconButton({
  label,
  title,
  className = "",
  shape = "rounded",
  size = "md",
  children,
  type = "button",
  ...rest
}: IconButtonProps) {
  const classes = [
    "ui-icon-button",
    shape === "circle" ? "is-circle" : "",
    size === "sm" ? "is-sm" : "",
    className,
  ].filter(Boolean).join(" ");
  return (
    <button
      type={type}
      className={classes}
      aria-label={label}
      title={title ?? label}
      {...rest}
    >
      {children ?? <CloseIcon />}
    </button>
  );
}
